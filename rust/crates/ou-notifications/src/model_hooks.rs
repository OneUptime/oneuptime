//! The hooks of the models whose services the notification code owns in Node, run by
//! `PgService` where Node's `DatabaseService` runs them.
//!
//! [`register_model_hooks`] registers every one of them; the server calls it, as it calls
//! each crate's, into the one `PgHookRegistry` it hands every `PgService`.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::{
    find_table, CreateBy, DbError, DeleteBy, FindBy, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate, PgHookRegistry, PgService,
    UpdateBy,
};
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::telephony_config::load_server_telephony_config_via_service;
use crate::voice_sms::TwilioClient;

/// The table of the links between a OneUptime user and their Slack or Microsoft Teams
/// account (`WorkspaceUserAuthToken`).
pub const WORKSPACE_USER_AUTH_TOKEN_TABLE: &str = "WorkspaceUserAuthToken";

/// Incoming call policies (`IncomingCallPolicy`).
pub const INCOMING_CALL_POLICY_TABLE: &str = "IncomingCallPolicy";

/// Incoming call policy escalation rules (`IncomingCallPolicyEscalationRule`).
pub const INCOMING_CALL_POLICY_ESCALATION_RULE_TABLE: &str = "IncomingCallPolicyEscalationRule";

/// Workspace user groups synced from Slack / Microsoft Teams (`WorkspaceUserGroup`).
pub const WORKSPACE_USER_GROUP_TABLE: &str = "WorkspaceUserGroup";

/// Scheduled workspace notification summaries (`WorkspaceNotificationSummary`).
pub const WORKSPACE_NOTIFICATION_SUMMARY_TABLE: &str = "WorkspaceNotificationSummary";

/// User incoming call caller-ID phone numbers (`UserIncomingCallNumber`).
pub const USER_INCOMING_CALL_NUMBER_TABLE: &str = "UserIncomingCallNumber";

/// What a write of a link by anybody but the sign-ins is refused with
/// (`WorkspaceUserAuthTokenService.WRITTEN_BY_SIGN_IN_ONLY_MESSAGE`).
pub const WRITTEN_BY_SIGN_IN_ONLY_MESSAGE: &str = "A Slack or Microsoft Teams account is connected only by signing in to it, under User Settings > Workspace.";

/// A read of the links, held to the ones a sign-in wrote (`onlyLinksMadeBySignIn`): a link
/// that names its creator was typed in through the API, when the API still wrote links,
/// and counts for nobody. A read that asks about the creator itself is left as it asks.
pub fn only_links_made_by_sign_in(mut query: Map<String, Value>) -> Map<String, Value> {
    if !query.contains_key("createdByUserId") && !query.contains_key("createdByUser") {
        query.insert("createdByUserId".to_string(), json!({ "_type": "IsNull" }));
    }
    query
}

/// The table of a person's notification methods that point at their link of each chat
/// (`WorkspaceType`): a method goes when its link goes.
fn notification_method_table(workspace_type: Option<&str>) -> Option<&'static str> {
    match workspace_type? {
        "Slack" => Some("UserSlack"),
        "MicrosoftTeams" => Some("UserMicrosoftTeams"),
        "Mattermost" => Some("UserMattermost"),
        _ => None,
    }
}

fn non_empty_field_str<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    let val = map.get(key)?;
    if val.is_null() {
        return None;
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then_some(trimmed);
    }
    if let Some(obj) = val.as_object() {
        if let Some(s) = obj.get("value").and_then(Value::as_str) {
            let trimmed = s.trim();
            return (!trimmed.is_empty()).then_some(trimmed);
        }
    }
    None
}

fn has_non_null_field(map: &Map<String, Value>, key: &str) -> bool {
    non_empty_field_str(map, key).is_some()
}

fn generate_six_digit_code() -> String {
    let bytes = Uuid::new_v4().into_bytes();
    let num = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) % 900_000 + 100_000;
    num.to_string()
}

/// Best-effort releases rented Twilio phone numbers attached to an `IncomingCallPolicy`
/// (both child `IncomingCallPolicyPhoneNumber` rows and legacy `callProviderPhoneNumberId`),
/// then soft-deletes the child rows (`#14454` Finding 6).
pub async fn release_twilio_numbers_for_policy(
    pool: &PgPool,
    service: &PgService,
    policy_id: Uuid,
) -> Result<(), DbError> {
    // Load policy legacy fields and all active child phone number rows.
    let policy_row = sqlx::query(
        r#"
        SELECT "projectCallSmsConfigId", "callProviderPhoneNumberId"
        FROM "IncomingCallPolicy"
        WHERE "_id" = $1 AND "deletedAt" IS NULL
        "#,
    )
    .bind(policy_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let child_rows = sqlx::query(
        r#"
        SELECT "_id", "projectCallSmsConfigId", "callProviderPhoneNumberId"
        FROM "IncomingCallPolicyPhoneNumber"
        WHERE "incomingCallPolicyId" = $1 AND "deletedAt" IS NULL
        "#,
    )
    .bind(policy_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let server_cfg =
        load_server_telephony_config_via_service(service, &|k| std::env::var(k).ok()).await;

    let mut to_release: Vec<(Option<Uuid>, String)> = Vec::new();
    for row in &child_rows {
        let cfg_id: Option<Uuid> = row.get("projectCallSmsConfigId");
        if let Some(sid) = row
            .get::<Option<String>, _>("callProviderPhoneNumberId")
            .filter(|s| !s.trim().is_empty())
        {
            to_release.push((cfg_id, sid));
        }
    }
    if let Some(prow) = &policy_row {
        let cfg_id: Option<Uuid> = prow.get("projectCallSmsConfigId");
        if let Some(sid) = prow
            .get::<Option<String>, _>("callProviderPhoneNumberId")
            .filter(|s| !s.trim().is_empty())
        {
            if !to_release.iter().any(|(_, existing)| existing == &sid) {
                to_release.push((cfg_id, sid));
            }
        }
    }

    for (cfg_id, phone_sid) in to_release {
        if let Some(client) =
            resolve_twilio_client_for_release(service, cfg_id, Some(&server_cfg)).await
        {
            if let Err(err) = client.release_number(&phone_sid).await {
                tracing::warn!(
                    policy_id = %policy_id,
                    phone_sid = %phone_sid,
                    error = %err,
                    "Best-effort Twilio phone number release failed during policy deletion"
                );
            }
        }
    }

    // Soft-delete child IncomingCallPolicyPhoneNumber rows so numbers are no longer marked attached.
    sqlx::query(
        r#"
        UPDATE "IncomingCallPolicyPhoneNumber"
        SET "deletedAt" = NOW(), "updatedAt" = NOW()
        WHERE "incomingCallPolicyId" = $1 AND "deletedAt" IS NULL
        "#,
    )
    .bind(policy_id)
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    Ok(())
}

/// Releases every rented Twilio phone number referencing a `ProjectCallSMSConfig` before
/// that config is deleted (`#14454` Finding 6).
pub async fn release_twilio_numbers_for_call_sms_config(
    pool: &PgPool,
    service: &PgService,
    config_id: Uuid,
) -> Result<(), DbError> {
    let server_cfg =
        load_server_telephony_config_via_service(service, &|k| std::env::var(k).ok()).await;
    let client =
        resolve_twilio_client_for_release(service, Some(config_id), Some(&server_cfg)).await;

    let child_rows = sqlx::query(
        r#"
        SELECT "_id", "callProviderPhoneNumberId"
        FROM "IncomingCallPolicyPhoneNumber"
        WHERE "projectCallSmsConfigId" = $1 AND "deletedAt" IS NULL
        "#,
    )
    .bind(config_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    if let Some(tw) = client.as_ref() {
        for row in &child_rows {
            if let Some(sid) = row
                .get::<Option<String>, _>("callProviderPhoneNumberId")
                .filter(|s| !s.trim().is_empty())
            {
                let _ = tw.release_number(&sid).await;
            }
        }
    }

    sqlx::query(
        r#"
        UPDATE "IncomingCallPolicyPhoneNumber"
        SET "deletedAt" = NOW(), "updatedAt" = NOW()
        WHERE "projectCallSmsConfigId" = $1 AND "deletedAt" IS NULL
        "#,
    )
    .bind(config_id)
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    Ok(())
}

async fn resolve_twilio_client_for_release(
    service: &PgService,
    config_id: Option<Uuid>,
    server_cfg: Option<&crate::telephony_config::ServerTelephonyConfig>,
) -> Option<TwilioClient> {
    if let (Some(cid), Some(table)) = (config_id, find_table("ProjectCallSMSConfig")) {
        if let Ok(Some(row)) = service
            .find_one_by_id(table, cid, None, &InteractionProps::root())
            .await
        {
            let sid = non_empty_field_str(&row, "twilioAccountSID");
            let tok = non_empty_field_str(&row, "twilioAuthToken");
            let from =
                non_empty_field_str(&row, "twilioPrimaryPhoneNumber").unwrap_or("+10000000000");
            if let (Some(s), Some(t)) = (sid, tok) {
                return Some(TwilioClient::new(s, t, from, None));
            }
        }
    }
    server_cfg
        .and_then(|c| c.twilio_credentials(true))
        .map(|(sid, tok, from)| TwilioClient::new(sid, tok, from, None))
}

/// The hooks of `WorkspaceUserAuthToken` (`WorkspaceUserAuthTokenService`): only the
/// sign-ins write a link, as OneUptime, and a read finds only the links they wrote. A
/// link that goes takes its person's notification methods of that chat in the project
/// with it: a rule routed to a method whose link is gone fails, where a person with no
/// such method is still reached through their verified methods.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkspaceUserAuthTokenHooks;

#[async_trait]
impl ModelHooks for WorkspaceUserAuthTokenHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.is_root {
            return Err(DbError::NotAuthorized(
                WRITTEN_BY_SIGN_IN_ONLY_MESSAGE.to_string(),
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        find_by.query = only_links_made_by_sign_in(std::mem::take(&mut find_by.query));
        Ok(OnFind::new(find_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root {
            return Err(DbError::NotAuthorized(
                WRITTEN_BY_SIGN_IN_ONLY_MESSAGE.to_string(),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select =
            json!({ "_id": true, "projectId": true, "userId": true, "workspaceType": true });
        let select = select.as_object().cloned().unwrap_or_default();
        let links = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        for link in links {
            let (Some(project_id), Some(user_id), Some(table)) = (
                link.get("projectId").filter(|id| !id.is_null()),
                link.get("userId").filter(|id| !id.is_null()),
                notification_method_table(link.get("workspaceType").and_then(Value::as_str))
                    .and_then(find_table),
            ) else {
                continue;
            };
            let mut methods = Map::new();
            methods.insert("projectId".to_string(), project_id.clone());
            methods.insert("userId".to_string(), user_id.clone());
            let mut methods = DeleteBy::new(methods, InteractionProps::root());
            methods.limit = LIMIT_MAX;
            ctx.service.delete_by(table, methods).await?;
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Validates `IncomingCallPolicy` fields (`repeatPolicyIfNoOneAnswersTimes` 1..=5,
/// `greetingLanguage`) and releases rented Twilio phone numbers on delete (`#14454` Finding 6).
#[derive(Debug, Clone, Copy, Default)]
pub struct IncomingCallPolicyHooks;

fn validate_incoming_call_policy_data(data: &Map<String, Value>) -> Result<(), DbError> {
    if let Some(times_val) = data.get("repeatPolicyIfNoOneAnswersTimes") {
        if !times_val.is_null() {
            let Some(n) = times_val.as_i64() else {
                return Err(DbError::BadData(
                    "repeatPolicyIfNoOneAnswersTimes must be an integer between 1 and 5."
                        .to_owned(),
                ));
            };
            if !(1..=5).contains(&n) {
                return Err(DbError::BadData(
                    "repeatPolicyIfNoOneAnswersTimes must be between 1 and 5.".to_owned(),
                ));
            }
        }
    }
    if let Some(lang_val) = data.get("greetingLanguage") {
        if let Some(s) = lang_val.as_str() {
            let t = s.trim();
            if !t.is_empty()
                && (!t
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    || t.len() > 20)
            {
                return Err(DbError::BadData(
                    "greetingLanguage must be a valid language code.".to_owned(),
                ));
            }
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for IncomingCallPolicyHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_incoming_call_policy_data(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_incoming_call_policy_data(&update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = json!({ "_id": true })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        if let Some(pool) = ctx.service.primary_pool() {
            for row in rows {
                if let Some(id_str) = non_empty_field_str(&row, "_id") {
                    if let Ok(policy_id) = Uuid::try_parse(id_str) {
                        release_twilio_numbers_for_policy(pool, ctx.service, policy_id).await?;
                    }
                }
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Enforces XOR (`onCallDutyPolicyScheduleId` XOR `userId`) on `IncomingCallPolicyEscalationRule`
/// (`#14454` Finding 6).
#[derive(Debug, Clone, Copy, Default)]
pub struct IncomingCallPolicyEscalationRuleHooks;

fn validate_escalation_rule_target(has_user: bool, has_schedule: bool) -> Result<(), DbError> {
    if has_user && has_schedule {
        return Err(DbError::BadData(
            "Cannot specify both a User and an On-Call Schedule on an escalation rule.".to_owned(),
        ));
    }
    if !has_user && !has_schedule {
        return Err(DbError::BadData(
            "Either a User or an On-Call Schedule must be specified.".to_owned(),
        ));
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for IncomingCallPolicyEscalationRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let has_user = has_non_null_field(&create_by.data, "userId");
        let has_schedule = has_non_null_field(&create_by.data, "onCallDutyPolicyScheduleId");
        validate_escalation_rule_target(has_user, has_schedule)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_target = update_by.data.contains_key("userId")
            || update_by.data.contains_key("onCallDutyPolicyScheduleId");
        if touches_target {
            let select = json!({ "_id": true, "userId": true, "onCallDutyPolicyScheduleId": true })
                .as_object()
                .cloned()
                .unwrap_or_default();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for existing in rows {
                let has_user = if update_by.data.contains_key("userId") {
                    has_non_null_field(&update_by.data, "userId")
                } else {
                    has_non_null_field(&existing, "userId")
                };
                let has_schedule = if update_by.data.contains_key("onCallDutyPolicyScheduleId") {
                    has_non_null_field(&update_by.data, "onCallDutyPolicyScheduleId")
                } else {
                    has_non_null_field(&existing, "onCallDutyPolicyScheduleId")
                };
                validate_escalation_rule_target(has_user, has_schedule)?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Refuses duplicate `(projectId, workspaceType, workspaceGroupId)` in `WorkspaceUserGroup`
/// (`#14454` Finding 6).
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkspaceUserGroupHooks;

#[async_trait]
impl ModelHooks for WorkspaceUserGroupHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let (Some(project_id), Some(ws_type), Some(group_id)) = (
            non_empty_field_str(&create_by.data, "projectId"),
            non_empty_field_str(&create_by.data, "workspaceType"),
            non_empty_field_str(&create_by.data, "workspaceGroupId"),
        ) else {
            return Ok(OnCreate::new(create_by));
        };
        if let (Some(pool), Ok(proj_uuid)) =
            (ctx.service.primary_pool(), Uuid::try_parse(project_id))
        {
            let exists: bool = sqlx::query_scalar(
                r#"
                SELECT EXISTS(
                    SELECT 1 FROM "WorkspaceUserGroup"
                    WHERE "projectId" = $1
                      AND "workspaceType" = $2
                      AND "workspaceGroupId" = $3
                      AND "deletedAt" IS NULL
                )
                "#,
            )
            .bind(proj_uuid)
            .bind(ws_type)
            .bind(group_id)
            .fetch_one(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            if exists {
                return Err(DbError::BadData(
                    "This workspace user group is already linked to this project.".to_owned(),
                ));
            }
        }
        Ok(OnCreate::new(create_by))
    }
}

/// Validates `WorkspaceNotificationSummary` and seeds `nextSendAt` when enabled (`#14454` Finding 6).
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkspaceNotificationSummaryHooks;

fn validate_and_seed_summary(data: &mut Map<String, Value>) -> Result<(), DbError> {
    if let Some(days) = data.get("numberOfDaysOfData").and_then(Value::as_i64) {
        if !(1..=365).contains(&days) {
            return Err(DbError::BadData(
                "numberOfDaysOfData must be between 1 and 365.".to_owned(),
            ));
        }
    }
    let is_enabled = data
        .get("isEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let has_next_send = data
        .get("nextSendAt")
        .is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()));
    if is_enabled && !has_next_send {
        if let Some(first_at) = data
            .get("sendFirstReportAt")
            .cloned()
            .filter(|v| !v.is_null())
        {
            data.insert("nextSendAt".to_owned(), first_at);
        } else {
            data.insert(
                "nextSendAt".to_owned(),
                Value::String(Utc::now().to_rfc3339()),
            );
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for WorkspaceNotificationSummaryHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_and_seed_summary(&mut create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(days) = update_by
            .data
            .get("numberOfDaysOfData")
            .and_then(Value::as_i64)
        {
            if !(1..=365).contains(&days) {
                return Err(DbError::BadData(
                    "numberOfDaysOfData must be between 1 and 365.".to_owned(),
                ));
            }
        }
        if update_by.data.get("isEnabled").and_then(Value::as_bool) == Some(true)
            && !update_by.data.contains_key("nextSendAt")
        {
            if let Some(first_at) = update_by
                .data
                .get("sendFirstReportAt")
                .cloned()
                .filter(|v| !v.is_null())
            {
                update_by.data.insert("nextSendAt".to_owned(), first_at);
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Generates a 6-digit `verificationCode` and forces `isVerified = false` on non-root
/// `UserIncomingCallNumber` creation (`#14451` Finding 1).
#[derive(Debug, Clone, Copy, Default)]
pub struct UserIncomingCallNumberHooks;

#[async_trait]
impl ModelHooks for UserIncomingCallNumberHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.is_root {
            create_by
                .data
                .insert("isVerified".to_owned(), Value::Bool(false));
        }
        if !has_non_null_field(&create_by.data, "verificationCode") {
            create_by.data.insert(
                "verificationCode".to_owned(),
                Value::String(generate_six_digit_code()),
            );
        }
        Ok(OnCreate::new(create_by))
    }
}

/// The tables whose hooks this crate holds, each with them.
fn model_hooks() -> [(&'static str, Arc<dyn ModelHooks>); 6] {
    [
        (
            WORKSPACE_USER_AUTH_TOKEN_TABLE,
            Arc::new(WorkspaceUserAuthTokenHooks),
        ),
        (
            INCOMING_CALL_POLICY_TABLE,
            Arc::new(IncomingCallPolicyHooks),
        ),
        (
            INCOMING_CALL_POLICY_ESCALATION_RULE_TABLE,
            Arc::new(IncomingCallPolicyEscalationRuleHooks),
        ),
        (
            WORKSPACE_USER_GROUP_TABLE,
            Arc::new(WorkspaceUserGroupHooks),
        ),
        (
            WORKSPACE_NOTIFICATION_SUMMARY_TABLE,
            Arc::new(WorkspaceNotificationSummaryHooks),
        ),
        (
            USER_INCOMING_CALL_NUMBER_TABLE,
            Arc::new(UserIncomingCallNumberHooks),
        ),
    ]
}

/// Registers the hooks of every model this crate owns into `registry`.
pub fn register_model_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    for (table, hooks) in model_hooks() {
        registry.register(table, hooks)?;
    }
    Ok(())
}
