//! Monitor/notification/on-call/repository validations and Team/User protection hooks.

use super::*;
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_security::disposable_email::{self, DISPOSABLE_EMAIL_SIGN_UP_MESSAGE};
use ou_security::email_domain_blocklist::{self, BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Part C: Validation & Limit Hooks (#14405 Findings 5, 6, 7)
// ============================================================================

#[derive(Debug, Default)]
pub(super) struct MonitorStepLimitHooks;

#[async_trait]
impl ModelHooks for MonitorStepLimitHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        assert_monitor_step_limit(create_by.data.get("monitorSteps"))?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        assert_monitor_step_limit(update_by.data.get("monitorSteps"))?;
        Ok(OnUpdate::new(update_by))
    }
}

#[derive(Debug, Clone)]
pub(super) struct MonitorTestLimitHooks {
    pub(super) postgres: Option<PgPool>,
}

#[async_trait]
impl ModelHooks for MonitorTestLimitHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        assert_monitor_step_limit(create_by.data.get("monitorSteps"))?;
        if !create_by.props.is_root {
            if let (Some(pool), Some(pid_str)) = (
                self.postgres.as_ref(),
                project_id_of(&create_by.data, &create_by.props),
            ) {
                if let Ok(pid) = Uuid::parse_str(&pid_str) {
                    let cutoff =
                        Utc::now() - ChronoDuration::minutes(MONITOR_TEST_WINDOW_IN_MINUTES);
                    let recent_count: i64 = sqlx::query_scalar(
                        r#"SELECT COUNT(*) FROM "MonitorTest"
                           WHERE "projectId" = $1 AND "createdAt" >= $2 AND "deletedAt" IS NULL"#,
                    )
                    .bind(pid)
                    .bind(cutoff)
                    .fetch_one(pool)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?;
                    if recent_count >= MAX_MONITOR_TESTS_PER_PROJECT_IN_WINDOW {
                        return Err(DbError::TooManyRequests(format!(
                            "This project has already run {MAX_MONITOR_TESTS_PER_PROJECT_IN_WINDOW} monitor tests in the last {MONITOR_TEST_WINDOW_IN_MINUTES} minutes. Wait a few minutes and try again."
                        )));
                    }
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }
}

fn is_valid_base32_totp_secret(raw: &str) -> bool {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '=')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    !cleaned.is_empty()
        && cleaned.len() >= 8
        && cleaned
            .bytes()
            .all(|b| matches!(b, b'A'..=b'Z' | b'2'..=b'7'))
}

pub(super) fn validate_totp_secret_value(raw: Option<&Value>) -> Result<(), DbError> {
    let text = extract_str(raw).unwrap_or_default();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(DbError::BadData(
            "One-time password secret must be a base32 setup key or an otpauth://totp/ URI."
                .to_string(),
        ));
    }
    if let Some(rest) = trimmed.strip_prefix("otpauth://") {
        let lower = rest.to_ascii_lowercase();
        if !lower.starts_with("totp/") {
            return Err(DbError::BadData(
                "Only otpauth://totp/ links are supported for one-time password secrets."
                    .to_string(),
            ));
        }
        let secret_param = rest.split_once('?').map(|(_, q)| q).and_then(|q| {
            q.split('&')
                .find_map(|kv| {
                    kv.split_once('=')
                        .filter(|(k, _)| k.eq_ignore_ascii_case("secret"))
                })
                .map(|(_, v)| v)
        });
        if secret_param.is_none_or(|s| !is_valid_base32_totp_secret(s)) {
            return Err(DbError::BadData(
                "The otpauth://totp/ link must include a valid base32 secret parameter."
                    .to_string(),
            ));
        }
        return Ok(());
    }
    if !is_valid_base32_totp_secret(trimmed) {
        return Err(DbError::BadData(
            "One-time password secret must be a valid base32 setup key or an otpauth://totp/ URI."
                .to_string(),
        ));
    }
    Ok(())
}

fn is_totp_secret_type(val: Option<&Value>) -> bool {
    extract_str(val).is_some_and(|s| {
        s.eq_ignore_ascii_case("totp") || s.eq_ignore_ascii_case("onetimepassword")
    })
}

#[derive(Debug, Default)]
pub(super) struct MonitorSecretTotpHooks;

#[async_trait]
impl ModelHooks for MonitorSecretTotpHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_totp_secret_type(create_by.data.get("secretType")) {
            validate_totp_secret_value(create_by.data.get("secretValue"))?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let explicit_type = update_by.data.get("secretType").cloned();
        let explicit_val = update_by.data.get("secretValue").cloned();
        if explicit_type.is_none() && explicit_val.is_none() {
            return Ok(OnUpdate::new(update_by));
        }
        if let Some(ref st) = explicit_type {
            if is_totp_secret_type(Some(st)) && explicit_val.is_some() {
                validate_totp_secret_value(explicit_val.as_ref())?;
            }
            return Ok(OnUpdate::new(update_by));
        }
        if let Some(ref sv) = explicit_val {
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert("secretType".to_string(), Value::Bool(true));
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
                .await?;
            if rows
                .iter()
                .any(|r| is_totp_secret_type(r.get("secretType")))
            {
                validate_totp_secret_value(Some(sv))?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Event type that permits selecting `minimumSecurityCasePriorityId`
/// (`NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION`).
const SECURITY_CASE_OPENED_EVENT_TYPE: &str =
    "Send notification when a security case opens or rises to my chosen priority";

/// Server-only `misc_data_props` key carrying `User.newUnverifiedTemporaryEmailExpires` from
/// `on_before_update` to `on_update_permitted` (after column RBAC checks).
const PENDING_EMAIL_LINK_EXPIRES_KEY: &str = "__ouPendingEmailLinkExpires";

fn read_minimum_security_case_priority_id(data: &mut PgRow) -> Result<Option<String>, DbError> {
    let from_id = data
        .get("minimumSecurityCasePriorityId")
        .and_then(relation_id::read);
    let from_rel = data
        .get("minimumSecurityCasePriority")
        .and_then(relation_id::read);
    if let (Some(ref a), Some(ref b)) = (&from_id, &from_rel) {
        if !a.eq_ignore_ascii_case(b) {
            return Err(DbError::BadData(
                "Minimum Security Case Priority names two different records. Send only one of them."
                    .to_string(),
            ));
        }
    }
    let resolved = from_rel.or(from_id);
    if let Some(ref id) = resolved {
        data.insert(
            "minimumSecurityCasePriorityId".to_string(),
            Value::String(id.clone()),
        );
        data.remove("minimumSecurityCasePriority");
    }
    Ok(resolved)
}

async fn check_minimum_security_case_priority(
    ctx: &HookContext<'_>,
    priority_id: &str,
    event_type: Option<&str>,
    project_ids: &[String],
) -> Result<(), DbError> {
    if let Some(evt) = event_type {
        if evt != SECURITY_CASE_OPENED_EVENT_TYPE {
            return Err(DbError::BadData(
                "Only the New Security Case setting has a priority to choose.".to_string(),
            ));
        }
    }
    if project_ids.is_empty() {
        return Ok(());
    }
    let Some(prio_table) = find_table("SecurityCasePriority") else {
        return Ok(());
    };
    let mut pq = Map::new();
    pq.insert("_id".to_string(), Value::String(priority_id.to_string()));
    let mut psel = Map::new();
    psel.insert("_id".to_string(), Value::Bool(true));
    psel.insert("projectId".to_string(), Value::Bool(true));
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let found = ctx
        .service
        .find_by(prio_table, pq, Some(&psel), None, 0, 1, &root, false)
        .await?;
    let priority_project_id = found
        .rows
        .first()
        .and_then(|r| r.get("projectId"))
        .and_then(relation_id::read);
    for pid in project_ids {
        let matches = priority_project_id
            .as_deref()
            .is_some_and(|owner_pid| owner_pid.eq_ignore_ascii_case(pid));
        if !matches {
            return Err(DbError::BadData(
                "Choose one of this project's security case priorities.".to_string(),
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Default)]
pub(super) struct UserNotificationSettingHooks;

#[async_trait]
impl ModelHooks for UserNotificationSettingHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = project_id_of(&create_by.data, &create_by.props);
        let user_id = create_by
            .data
            .get("userId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.user_id.clone());
        let event_type = extract_str(create_by.data.get("eventType"));
        if let (Some(pid), Some(uid), Some(evt)) =
            (project_id.as_deref(), user_id.as_deref(), event_type.as_deref())
        {
            if !evt.trim().is_empty() {
                let mut q = Map::new();
                q.insert("projectId".to_string(), Value::String(pid.to_string()));
                q.insert("userId".to_string(), Value::String(uid.to_string()));
                q.insert("eventType".to_string(), Value::String(evt.to_string()));
                let mut sel = Map::new();
                sel.insert("_id".to_string(), Value::Bool(true));
                let mut root = InteractionProps::root();
                root.ignore_hooks = true;
                let existing = ctx
                    .service
                    .find_by(ctx.table, q, Some(&sel), None, 0, 1, &root, false)
                    .await?;
                if !existing.rows.is_empty() {
                    return Err(DbError::BadData(format!(
                        "Notification setting for {evt} already exists for this user."
                    )));
                }
            }
        }
        if let Some(priority_id) = read_minimum_security_case_priority_id(&mut create_by.data)? {
            let project_ids: Vec<String> = project_id.into_iter().collect();
            check_minimum_security_case_priority(
                &ctx,
                &priority_id,
                event_type.as_deref(),
                &project_ids,
            )
            .await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let priority_id = read_minimum_security_case_priority_id(&mut update_by.data)?;
        if let Some(ref prio_id) = priority_id {
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert("eventType".to_string(), Value::Bool(true));
            sel.insert("projectId".to_string(), Value::Bool(true));
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
                .await?;
            let mut project_ids = Vec::new();
            let mut seen_projects = HashSet::new();
            let sent_event_type = extract_str(update_by.data.get("eventType"));
            for row in &rows {
                if let Some(pid) = row.get("projectId").and_then(relation_id::read) {
                    if seen_projects.insert(pid.to_ascii_lowercase()) {
                        project_ids.push(pid);
                    }
                }
            }
            check_minimum_security_case_priority(&ctx, prio_id, None, &project_ids).await?;
            for row in &rows {
                let effective_event = sent_event_type
                    .clone()
                    .or_else(|| extract_str(row.get("eventType")));
                if effective_event.as_deref() != Some(SECURITY_CASE_OPENED_EVENT_TYPE) {
                    return Err(DbError::BadData(
                        "Only the New Security Case setting has a priority to choose.".to_string(),
                    ));
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[derive(Debug, Default)]
pub(super) struct ReminderIntervalValidationHooks;

fn validate_reminder_interval(data: &PgRow) -> Result<(), DbError> {
    if let Some(val) = data.get("reminderIntervalInMinutes") {
        let mins = val
            .as_i64()
            .or_else(|| val.as_f64().map(|f| f as i64))
            .unwrap_or(0);
        if !(MIN_REMINDER_INTERVAL_MINUTES..=MAX_REMINDER_INTERVAL_MINUTES).contains(&mins) {
            return Err(DbError::BadData(
                "Reminder interval must be between 1 minute and 1 year (525600 minutes)."
                    .to_string(),
            ));
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for ReminderIntervalValidationHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_reminder_interval(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_reminder_interval(&update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }
}

#[derive(Debug, Default)]
pub(super) struct CodeRepositoryHooks;

fn normalize_code_repository(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(org) = extract_str(data.get("organizationName")) {
        let trimmed = org.trim().to_string();
        if trimmed.is_empty() {
            return Err(DbError::BadData(
                "Organization name cannot be blank.".to_string(),
            ));
        }
        data.insert("organizationName".to_string(), Value::String(trimmed));
    }
    if let Some(repo) = extract_str(data.get("repositoryName")) {
        let trimmed = repo.trim().to_string();
        if trimmed.is_empty() {
            return Err(DbError::BadData(
                "Repository name cannot be blank.".to_string(),
            ));
        }
        data.insert("repositoryName".to_string(), Value::String(trimmed));
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for CodeRepositoryHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        normalize_code_repository(&mut create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        normalize_code_repository(&mut update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }
}

// ============================================================================
// Part D: Built-in Team Protection (#14487) & User Email Change Hold (#14490)
// ============================================================================

/// Refusal when deleting a built-in project team (`BuiltInTeam.BUILT_IN_TEAM_DELETE_MESSAGE`).
pub(super) const BUILT_IN_TEAM_DELETE_MESSAGE: &str =
    "This team comes with every project and can't be deleted.";

/// Refusal when adding owners to a built-in project team (`BuiltInTeam.BUILT_IN_TEAM_OWNERS_MESSAGE`).
pub(super) const BUILT_IN_TEAM_OWNERS_MESSAGE: &str =
    "This team comes with every project and can't have owners.";

/// Refusal when mutating teams while SCIM Push Groups manages the project.
pub(super) const SCIM_PUSH_GROUPS_CREATE_TEAM_MESSAGE: &str =
    "Cannot create teams while SCIM Push Groups is enabled for this project. Disable Push Groups to manage teams from OneUptime.";

/// Refusal when deleting teams while SCIM Push Groups manages the project.
pub(super) const SCIM_PUSH_GROUPS_DELETE_TEAM_MESSAGE: &str =
    "Cannot delete teams while SCIM Push Groups is enabled for this project. Disable Push Groups to manage teams from OneUptime.";

/// Refusal when a non-root caller attempts to set `User.newUnverifiedTemporaryEmail` directly.
pub(super) const PENDING_EMAIL_NOT_WRITABLE_MESSAGE: &str = "A new email address waits until it is confirmed, so it cannot be set directly. Change your email address to send a new address a link.";

/// Refusal when a non-root, non-master-admin caller tries to change another user's email address.
pub(super) const OWN_EMAIL_ONLY_MESSAGE: &str = "You can only change your own email address.";

async fn is_scim_push_groups_enabled(
    ctx: &HookContext<'_>,
    project_id: &str,
    enterprise_features: Option<&dyn EnterpriseFeatures>,
) -> Result<bool, DbError> {
    if let Some(features) = enterprise_features {
        if !features.is_feature_active("scim") {
            return Ok(false);
        }
    } else if let Some(gate) = ctx.service.rbac().edition_gate.as_deref() {
        if gate.check_table_write("ProjectSCIM").is_err() {
            return Ok(false);
        }
    }
    let Some(scim_table) = find_table("ProjectSCIM") else {
        return Ok(false);
    };
    let mut q = Map::new();
    q.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    q.insert("enablePushGroups".to_string(), Value::Bool(true));
    let mut sel = Map::new();
    sel.insert("_id".to_string(), Value::Bool(true));
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let found = ctx
        .service
        .find_by(scim_table, q, Some(&sel), None, 0, 1, &root, false)
        .await?;
    Ok(!found.rows.is_empty())
}

#[derive(Debug, Default)]
pub(super) struct TeamBuiltInProtectionHooks {
    pub(super) enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
}

#[async_trait]
impl ModelHooks for TeamBuiltInProtectionHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = project_id_of(&create_by.data, &create_by.props)
            .ok_or_else(|| DbError::BadData("Project ID cannot be null".to_string()))?;
        create_by
            .data
            .insert("projectId".to_string(), Value::String(project_id.clone()));
        if !create_by.props.is_root
            && is_scim_push_groups_enabled(
                &ctx,
                &project_id,
                self.enterprise_features.as_deref(),
            )
            .await?
        {
            return Err(DbError::BadData(
                SCIM_PUSH_GROUPS_CREATE_TEAM_MESSAGE.to_string(),
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));
        select.insert("isTeamEditable".to_string(), Value::Bool(true));
        let teams = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for team in &teams {
            if team.get("isTeamEditable").and_then(Value::as_bool) == Some(false) {
                let name = team
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("This");
                return Err(DbError::BadData(format!(
                    "{name} team cannot be updated because its a critical team for this project."
                )));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));
        select.insert("isTeamDeleteable".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        let teams = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        if !delete_by.props.is_root {
            let mut checked = HashSet::new();
            for team in &teams {
                if let Some(pid) = team.get("projectId").and_then(relation_id::read) {
                    if checked.insert(pid.to_ascii_lowercase())
                        && is_scim_push_groups_enabled(
                            &ctx,
                            &pid,
                            self.enterprise_features.as_deref(),
                        )
                        .await?
                    {
                        return Err(DbError::BadData(
                            SCIM_PUSH_GROUPS_DELETE_TEAM_MESSAGE.to_string(),
                        ));
                    }
                }
            }
        }

        let mut deletable_ids = Vec::new();
        for team in &teams {
            if team.get("isTeamDeleteable").and_then(Value::as_bool) == Some(false) {
                return Err(DbError::BadData(BUILT_IN_TEAM_DELETE_MESSAGE.to_string()));
            }
            if let Some(tid) = team.get("_id").and_then(relation_id::read) {
                deletable_ids.push(tid);
            }
        }
        if !deletable_ids.is_empty() {
            if let Some(tm_table) = find_table("TeamMember") {
                for tid in &deletable_ids {
                    let mut dq = Map::new();
                    dq.insert("teamId".to_string(), Value::String(tid.clone()));
                    let _ = ctx
                        .service
                        .delete_by(tm_table, DeleteBy::new(dq, InteractionProps::root()))
                        .await?;
                }
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

#[derive(Debug, Default)]
pub(super) struct TeamOwnerBuiltInGuardHooks;

#[async_trait]
impl ModelHooks for TeamOwnerBuiltInGuardHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let team_id = create_by
            .data
            .get("ownedTeamId")
            .and_then(relation_id::read)
            .or_else(|| create_by.data.get("teamId").and_then(relation_id::read))
            .or_else(|| create_by.data.get("team").and_then(relation_id::read));
        if let (Some(team_table), Some(tid)) = (find_table("Team"), team_id) {
            let mut tq = Map::new();
            tq.insert("_id".to_string(), Value::String(tid));
            let mut tsel = Map::new();
            tsel.insert("isTeamEditable".to_string(), Value::Bool(true));
            let mut root = InteractionProps::root();
            root.ignore_hooks = true;
            if let Some(team) = ctx
                .service
                .find_by(team_table, tq, Some(&tsel), None, 0, 1, &root, false)
                .await?
                .rows
                .into_iter()
                .next()
            {
                if team.get("isTeamEditable").and_then(Value::as_bool) == Some(false) {
                    return Err(DbError::BadData(BUILT_IN_TEAM_OWNERS_MESSAGE.to_string()));
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }
}

struct PendingEmailChangeCarry {
    user_id: String,
    new_email: String,
    link_expires: String,
}

fn read_email_field(val: &Value) -> Option<String> {
    let raw = match val {
        Value::String(s) => Some(s.as_str()),
        Value::Object(map) => map.get("value").and_then(Value::as_str),
        _ => None,
    }?;
    let trimmed = raw.trim().to_ascii_lowercase();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Where [`UserEmailChangeHooks`] reads the email domains a master admin
/// blocked: `GlobalConfig.blockedEmailDomains` on a server, a list of its own
/// in tests.
#[derive(Debug, Default)]
pub(super) enum BlockedEmailDomains {
    /// `GlobalConfig.blockedEmailDomains`, read when an address changes.
    #[default]
    GlobalConfig,
    /// A list as a master admin types it.
    #[cfg(test)]
    Listed(Option<String>),
}

impl BlockedEmailDomains {
    /// The list as typed (`GlobalConfig.blockedEmailDomains`), `None` when
    /// none is.
    async fn read(&self, ctx: HookContext<'_>) -> Result<Option<String>, DbError> {
        match self {
            Self::GlobalConfig => {
                let Some(table) = find_table("GlobalConfig") else {
                    return Ok(None);
                };
                let select =
                    Map::from_iter([("blockedEmailDomains".to_string(), Value::Bool(true))]);
                let mut root = InteractionProps::root();
                root.ignore_hooks = true;
                let found = ctx
                    .service
                    .find_by(table, Map::new(), Some(&select), None, 0, 1, &root, false)
                    .await?;
                Ok(found
                    .rows
                    .first()
                    .and_then(|row| row.get("blockedEmailDomains"))
                    .and_then(Value::as_str)
                    .map(str::to_string))
            }
            #[cfg(test)]
            Self::Listed(list) => Ok(list.clone()),
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct UserEmailChangeHooks {
    pub(super) blocked_email_domains: BlockedEmailDomains,
}

#[async_trait]
impl ModelHooks for UserEmailChangeHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        update_by
            .misc_data_props
            .remove(PENDING_EMAIL_LINK_EXPIRES_KEY);
        if let Some(pending) = update_by.data.get("newUnverifiedTemporaryEmail") {
            let is_empty = pending.is_null()
                || pending.as_str().is_some_and(|s| s.trim().is_empty())
                || pending
                    .as_object()
                    .and_then(|o| o.get("value"))
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.trim().is_empty());
            if !is_empty && !update_by.props.is_root {
                return Err(DbError::BadData(
                    PENDING_EMAIL_NOT_WRITABLE_MESSAGE.to_string(),
                ));
            }
            if is_empty {
                update_by
                    .misc_data_props
                    .insert(PENDING_EMAIL_LINK_EXPIRES_KEY.to_string(), Value::Null);
            }
        }
        // OneUptime Cloud keeps no account at a disposable email service
        // (`ou_security::disposable_email`), and no server one at a domain
        // its master admin blocked (`ou_security::email_domain_blocklist`):
        // an account's address is not changed to one, as no account signs up
        // with one. OneUptime's own writes (root) are not asked; a master
        // admin's are.
        if !update_by.props.is_root {
            if let Some(requested) = update_by.data.get("email").and_then(read_email_field) {
                if disposable_email::is_refused_for_account(
                    &requested,
                    ctx.service.rbac().is_billing_enabled,
                ) {
                    return Err(DbError::BadData(
                        DISPOSABLE_EMAIL_SIGN_UP_MESSAGE.to_string(),
                    ));
                }
                let blocked = self.blocked_email_domains.read(ctx).await?;
                if email_domain_blocklist::is_listed(
                    &requested,
                    &email_domain_blocklist::parse(blocked.as_deref()),
                ) {
                    return Err(DbError::BadData(
                        BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE.to_string(),
                    ));
                }
            }
        }
        if update_by.props.is_root || update_by.props.is_master_admin {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(requested) = update_by.data.get("email").and_then(read_email_field) else {
            return Ok(OnUpdate::new(update_by));
        };
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("email".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let changing: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|row| {
                let id = row.get("_id").and_then(Value::as_str)?.to_string();
                let current = row
                    .get("email")
                    .and_then(read_email_field)
                    .unwrap_or_default();
                (!current.eq_ignore_ascii_case(&requested)).then_some((id, current))
            })
            .collect();
        if changing.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let caller_user_id = update_by.props.user_id.as_deref().unwrap_or("");
        if changing.len() != 1 || !changing[0].0.eq_ignore_ascii_case(caller_user_id) {
            return Err(DbError::BadData(OWN_EMAIL_ONLY_MESSAGE.to_string()));
        }
        let user_id = changing[0].0.clone();
        let link_expires = (Utc::now() + ChronoDuration::hours(24)).to_rfc3339();
        update_by.data.remove("email");
        update_by.data.insert(
            "newUnverifiedTemporaryEmail".to_string(),
            Value::String(requested.clone()),
        );
        update_by.misc_data_props.insert(
            PENDING_EMAIL_LINK_EXPIRES_KEY.to_string(),
            Value::String(link_expires.clone()),
        );
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(PendingEmailChangeCarry {
                user_id,
                new_email: requested,
                link_expires,
            }),
        ))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(expires_val) = update_by
            .misc_data_props
            .remove(PENDING_EMAIL_LINK_EXPIRES_KEY)
        {
            if !(update_by.props.is_root
                && update_by
                    .data
                    .contains_key("newUnverifiedTemporaryEmailExpires"))
            {
                update_by
                    .data
                    .insert("newUnverifiedTemporaryEmailExpires".to_string(), expires_val);
            }
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pending) = on_update.carry_forward.take::<PendingEmailChangeCarry>() else {
            return Ok(());
        };
        let mut root_no_hooks = InteractionProps::root();
        root_no_hooks.ignore_hooks = true;
        let mut email_q = Map::new();
        email_q.insert(
            "email".to_string(),
            Value::String(pending.new_email.clone()),
        );
        let mut email_sel = Map::new();
        email_sel.insert("_id".to_string(), Value::Bool(true));
        let found = ctx
            .service
            .find_by(
                ctx.table,
                email_q,
                Some(&email_sel),
                None,
                0,
                1,
                &root_no_hooks,
                false,
            )
            .await?;
        if let Some(holder_id) = found
            .rows
            .first()
            .and_then(|r| r.get("_id"))
            .and_then(relation_id::read)
        {
            if !holder_id.eq_ignore_ascii_case(&pending.user_id) {
                return Ok(());
            }
        }
        if let Some(evt_table) = find_table("EmailVerificationToken") {
            let mut row = Map::new();
            row.insert("userId".to_string(), Value::String(pending.user_id));
            row.insert("email".to_string(), Value::String(pending.new_email));
            row.insert(
                "token".to_string(),
                Value::String(Uuid::new_v4().to_string()),
            );
            row.insert("expires".to_string(), Value::String(pending.link_expires));
            let _ = ctx
                .service
                .create(evt_table, row, &InteractionProps::root(), Vec::new())
                .await;
        }
        Ok(())
    }
}
