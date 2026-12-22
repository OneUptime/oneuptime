//! The hooks of the models whose services the notification code owns in Node, run by
//! `PgService` where Node's `DatabaseService` runs them.
//!
//! [`register_model_hooks`] registers every one of them; the server calls it, as it calls
//! each crate's, into the one `PgHookRegistry` it hands every `PgService`.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, DeleteBy, FindBy, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate, PgHookRegistry, PgService,
    UpdateBy,
};
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::aws_sts::is_valid_aws_iam_role_arn;
use crate::telephony_config::load_server_telephony_config_via_service;
use crate::video_calls::{VideoCallCreateHooks, ALERT_VIDEO_CALL_TABLE, INCIDENT_VIDEO_CALL_TABLE};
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

/// Project video call provider connections (`VideoCallConnection`).
pub const VIDEO_CALL_CONNECTION_TABLE: &str = "VideoCallConnection";

const DEFAULT_ZOOM_TOKEN_URL: &str = "https://zoom.us/oauth/token";
const DEFAULT_ZOOM_REVOKE_URL: &str = "https://zoom.us/oauth/revoke";
const DEFAULT_GOOGLE_REVOKE_URL: &str = "https://oauth2.googleapis.com/revoke";
const VIDEO_CALL_REVOKE_TIMEOUT: Duration = Duration::from_secs(15);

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
        SELECT "projectCallSMSConfigId", "callProviderPhoneNumberId"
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
        SELECT "_id", "projectCallSMSConfigId", "callProviderPhoneNumberId"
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
        let cfg_id: Option<Uuid> = row.get("projectCallSMSConfigId");
        if let Some(sid) = row
            .get::<Option<String>, _>("callProviderPhoneNumberId")
            .filter(|s| !s.trim().is_empty())
        {
            to_release.push((cfg_id, sid));
        }
    }
    if let Some(prow) = &policy_row {
        let cfg_id: Option<Uuid> = prow.get("projectCallSMSConfigId");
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
        WHERE "projectCallSMSConfigId" = $1 AND "deletedAt" IS NULL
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
                if let Err(err) = tw.release_number(&sid).await {
                    tracing::warn!(
                        error = %err,
                        config_id = %config_id,
                        provider_sid = %sid,
                        "Failed to release Twilio phone number while deleting ProjectCallSMSConfig"
                    );
                }
            }
        }
    }

    sqlx::query(
        r#"
        UPDATE "IncomingCallPolicyPhoneNumber"
        SET "deletedAt" = NOW(), "updatedAt" = NOW()
        WHERE "projectCallSMSConfigId" = $1 AND "deletedAt" IS NULL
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

/// What a group that would follow no schedule is refused with
/// (`WorkspaceUserGroupService.getNoScheduleMessage`).
pub fn workspace_user_group_no_schedule_message(product_name: &str) -> String {
    format!(
        "A user group follows at least one on-call schedule. To stop {product_name} from updating it, delete it instead."
    )
}

/// What a second record of a group the project keeps in step already is
/// refused with (`WorkspaceUserGroupService.ALREADY_LINKED_MESSAGE`).
pub const WORKSPACE_USER_GROUP_ALREADY_LINKED_MESSAGE: &str =
    "This user group already follows on-call schedules in this project. Add the schedule to it instead.";

/// Whether a list of schedules, as a write sends it, names one at least
/// (`WorkspaceUserGroupService.namesASchedule`).
fn names_a_schedule(value: Option<&Value>) -> bool {
    let Some(Value::Array(schedules)) = value else {
        return false;
    };
    schedules.iter().any(|schedule| match schedule {
        Value::String(id) => !id.trim().is_empty(),
        Value::Object(_) => {
            ou_db_pg::relation_id::read(schedule).is_some_and(|id| !id.trim().is_empty())
        }
        _ => false,
    })
}

/// The rules of an on-call user group record (Node's
/// `WorkspaceUserGroupService`), the project's references being checked
/// before them:
///
/// - a new record names Slack or Microsoft Teams, the group's id there, a
///   Microsoft Teams tag's team, and at least one schedule; its name is
///   trimmed and held to what the workspace takes;
/// - a project links a workspace's group once: a second schedule is added
///   to the record that keeps it in step already;
/// - an update may change the schedules, never down to none;
/// - a new record, or one whose schedules changed, is looked at at once: the
///   worker job takes it at its next minute (Node synced it in the
///   background straight away).
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkspaceUserGroupHooks;

impl WorkspaceUserGroupHooks {
    /// What a new record must be (`checkCreate`).
    fn check_create(data: &mut Map<String, Value>) -> Result<(), DbError> {
        let workspace_type = data
            .get("workspaceType")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if workspace_type != "Slack" && workspace_type != "MicrosoftTeams" {
            return Err(DbError::BadData(
                "Workspace Type must be Slack or MicrosoftTeams.".to_owned(),
            ));
        }
        let Some(group_id) = non_empty_field_str(data, "workspaceGroupId").map(str::to_owned)
        else {
            return Err(DbError::BadData(
                "Workspace Group ID is required: the id of the Slack user group or the Microsoft Teams tag.".to_owned(),
            ));
        };
        data.insert("workspaceGroupId".to_owned(), json!(group_id));
        let is_teams = workspace_type == "MicrosoftTeams";
        if is_teams {
            let Some(team_id) = non_empty_field_str(data, "workspaceTeamId").map(str::to_owned)
            else {
                return Err(DbError::BadData(
                    "Workspace Team ID is required for a Microsoft Teams tag: the team the tag is in.".to_owned(),
                ));
            };
            data.insert("workspaceTeamId".to_owned(), json!(team_id));
        }
        if let Some(name) = non_empty_field_str(data, "name").map(str::to_owned) {
            let max = if is_teams {
                crate::workspace_user_groups::MICROSOFT_TEAMS_TAG_NAME_MAX_LENGTH
            } else {
                crate::workspace_user_groups::SLACK_USER_GROUP_NAME_MAX_LENGTH
            };
            data.insert(
                "name".to_owned(),
                json!(crate::workspace_user_groups::first_chars(&name, max)),
            );
        }
        if !names_a_schedule(data.get("onCallDutyPolicySchedules")) {
            return Err(DbError::BadData(workspace_user_group_no_schedule_message(
                crate::workspace_user_groups::ONEUPTIME_PRODUCT_NAME,
            )));
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for WorkspaceUserGroupHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        Self::check_create(&mut create_by.data)?;
        let project_id = create_by
            .props
            .tenant_id
            .clone()
            .or_else(|| non_empty_field_str(&create_by.data, "projectId").map(str::to_owned));
        let (Some(project_id), Some(ws_type), Some(group_id)) = (
            project_id,
            non_empty_field_str(&create_by.data, "workspaceType"),
            non_empty_field_str(&create_by.data, "workspaceGroupId"),
        ) else {
            return Ok(OnCreate::new(create_by));
        };
        if let (Some(pool), Ok(proj_uuid)) =
            (ctx.service.primary_pool(), Uuid::try_parse(&project_id))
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
                    WORKSPACE_USER_GROUP_ALREADY_LINKED_MESSAGE.to_owned(),
                ));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn check_update_before_references(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let schedules = update_by.data.get("onCallDutyPolicySchedules");
        if schedules.is_some() && !names_a_schedule(schedules) {
            return Err(DbError::BadData(workspace_user_group_no_schedule_message(
                crate::workspace_user_groups::ONEUPTIME_PRODUCT_NAME,
            )));
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        // A group whose schedules changed takes their people: due now.
        let update_by = &on_update.update_by;
        let schedules_changed = update_by.data.contains_key("onCallDutyPolicySchedules")
            || update_by
                .list_changes
                .as_ref()
                .is_some_and(|changes| changes.contains_key("onCallDutyPolicySchedules"));
        if !schedules_changed || updated_ids.is_empty() {
            return Ok(());
        }
        if let Some(pool) = ctx.service.primary_pool() {
            if let Err(err) = sqlx::query(
                r#"UPDATE "WorkspaceUserGroup" SET "nextSyncAt" = NOW()
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(updated_ids)
            .execute(pool)
            .await
            {
                tracing::error!(error = %err, "Could not ask for an on-call user group to be looked at.");
            }
        }
        Ok(())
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

/// Withdraws each deleted OAuth `VideoCallConnection`'s sign-in at Zoom or Google
/// once no other active connection still shares `(provider, connectedAccountId)`
/// (`#14454` Finding 6, matching Node's `VideoCallConnectionService.onBeforeDelete` /
/// `onDeleteSuccess`). Best-effort: never blocks deletion if the provider cannot be reached.
#[derive(Debug, Clone)]
pub struct VideoCallConnectionOAuthRevocationHooks {
    zoom_client_id: Option<String>,
    zoom_client_secret: Option<String>,
    zoom_token_url: String,
    zoom_revoke_url: String,
    google_revoke_url: String,
}

impl Default for VideoCallConnectionOAuthRevocationHooks {
    fn default() -> Self {
        Self::from_env()
    }
}

impl VideoCallConnectionOAuthRevocationHooks {
    /// Builds the hook reading Zoom app credentials from the process environment.
    pub fn from_env() -> Self {
        let non_empty = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        Self {
            zoom_client_id: non_empty("ZOOM_APP_CLIENT_ID"),
            zoom_client_secret: std::env::var("ZOOM_APP_CLIENT_SECRET")
                .ok()
                .filter(|v| !v.is_empty()),
            zoom_token_url: DEFAULT_ZOOM_TOKEN_URL.to_owned(),
            zoom_revoke_url: DEFAULT_ZOOM_REVOKE_URL.to_owned(),
            google_revoke_url: DEFAULT_GOOGLE_REVOKE_URL.to_owned(),
        }
    }

    /// Builds the hook with explicit provider credentials and endpoints (for tests).
    pub fn with_endpoints(
        zoom_client_id: Option<String>,
        zoom_client_secret: Option<String>,
        zoom_token_url: impl Into<String>,
        zoom_revoke_url: impl Into<String>,
        google_revoke_url: impl Into<String>,
    ) -> Self {
        Self {
            zoom_client_id,
            zoom_client_secret,
            zoom_token_url: zoom_token_url.into(),
            zoom_revoke_url: zoom_revoke_url.into(),
            google_revoke_url: google_revoke_url.into(),
        }
    }

    async fn revoke_at_provider(&self, provider: &str, secrets: &Value) -> Result<(), String> {
        let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(VIDEO_CALL_REVOKE_TIMEOUT)
            .build()
            .map_err(|e| e.to_string())?;

        match provider {
            "MicrosoftTeams" | "Microsoft Teams" => Ok(()),
            "GoogleMeet" | "Google Meet" => {
                let token = secrets
                    .get("refreshToken")
                    .or_else(|| secrets.get("accessToken"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Missing Google token for revocation.".to_owned())?;
                let resp = client
                    .post(&self.google_revoke_url)
                    .header("Accept", "application/json")
                    .form(&[("token", token)])
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !resp.status().is_success() {
                    return Err(format!("Google revoke returned HTTP {}", resp.status()));
                }
                Ok(())
            }
            "Zoom" => {
                let (Some(client_id), Some(client_secret)) = (
                    self.zoom_client_id.as_deref(),
                    self.zoom_client_secret.as_deref(),
                ) else {
                    return Err("Zoom OAuth app credentials are not configured.".to_owned());
                };
                let basic = BASE64_STANDARD.encode(format!("{client_id}:{client_secret}"));
                let fresh_access = secrets
                    .get("accessToken")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .filter(|_| {
                        secrets
                            .get("accessTokenExpiresAt")
                            .and_then(Value::as_str)
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                            .is_some_and(|exp| {
                                exp.with_timezone(&Utc) > Utc::now() + ChronoDuration::seconds(60)
                            })
                    })
                    .map(str::to_owned);

                let access_token = match fresh_access {
                    Some(tok) => tok,
                    None => {
                        let refresh_token = secrets
                            .get("refreshToken")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| {
                                "Missing Zoom refreshToken for revocation.".to_owned()
                            })?;
                        let refresh_resp = client
                            .post(&self.zoom_token_url)
                            .header("Authorization", format!("Basic {basic}"))
                            .header("Accept", "application/json")
                            .form(&[
                                ("grant_type", "refresh_token"),
                                ("refresh_token", refresh_token),
                            ])
                            .send()
                            .await
                            .map_err(|e| e.to_string())?;
                        if !refresh_resp.status().is_success() {
                            return Err(format!(
                                "Zoom token refresh before revoke returned HTTP {}",
                                refresh_resp.status()
                            ));
                        }
                        let body: Value = refresh_resp.json().await.map_err(|e| e.to_string())?;
                        body.get("access_token")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| {
                                "Zoom token refresh response missing access_token.".to_owned()
                            })?
                            .to_owned()
                    }
                };

                let resp = client
                    .post(&self.zoom_revoke_url)
                    .header("Authorization", format!("Basic {basic}"))
                    .header("Accept", "application/json")
                    .form(&[("token", access_token.as_str())])
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !resp.status().is_success() {
                    return Err(format!("Zoom revoke returned HTTP {}", resp.status()));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

fn parse_video_call_secrets_value(raw: Option<&Value>) -> Option<Value> {
    match raw? {
        Value::Object(map) if !map.is_empty() => Some(Value::Object(map.clone())),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            serde_json::from_str::<Value>(trimmed)
                .ok()
                .filter(|v| v.is_object())
        }
        _ => None,
    }
}

#[derive(Debug, Clone)]
struct DeletedVideoCallSignIn {
    provider: String,
    account_id: String,
    secrets: Value,
}

#[derive(Debug, Clone)]
struct DeletedVideoCallSignIns(Vec<DeletedVideoCallSignIn>);

#[async_trait]
impl ModelHooks for VideoCallConnectionOAuthRevocationHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = json!({
            "_id": true,
            "authMethod": true,
            "provider": true,
            "secrets": true,
            "connectedAccountId": true,
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let connections = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        let mut sign_ins: Vec<DeletedVideoCallSignIn> = Vec::new();
        for conn in connections {
            let auth_method = non_empty_field_str(&conn, "authMethod").unwrap_or("");
            if !auth_method.eq_ignore_ascii_case("OAuth") {
                continue;
            }
            let Some(provider) = non_empty_field_str(&conn, "provider") else {
                continue;
            };
            let Some(account_id) = non_empty_field_str(&conn, "connectedAccountId") else {
                continue;
            };
            let Some(secrets) = parse_video_call_secrets_value(conn.get("secrets")) else {
                continue;
            };
            sign_ins.push(DeletedVideoCallSignIn {
                provider: provider.to_owned(),
                account_id: account_id.to_owned(),
                secrets,
            });
        }

        let mut on_delete = OnDelete::new(delete_by);
        if !sign_ins.is_empty() {
            on_delete.carry_forward = CarryForward::new(DeletedVideoCallSignIns(sign_ins));
        }
        Ok(on_delete)
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(DeletedVideoCallSignIns(items)) =
            on_delete.carry_forward.take::<DeletedVideoCallSignIns>()
        else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };

        let mut withdrawn: HashSet<(String, String)> = HashSet::new();
        for item in items {
            let key = (item.provider.clone(), item.account_id.clone());
            if !withdrawn.insert(key) {
                continue;
            }

            let still_used: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)
                   FROM "VideoCallConnection"
                   WHERE "provider" = $1
                     AND "authMethod" = 'OAuth'
                     AND "connectedAccountId" = $2
                     AND "deletedAt" IS NULL"#,
            )
            .bind(&item.provider)
            .bind(&item.account_id)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
            if still_used > 0 {
                continue;
            }

            if let Err(err) = self.revoke_at_provider(&item.provider, &item.secrets).await {
                tracing::warn!(
                    provider = %item.provider,
                    error = %err,
                    "Could not withdraw the sign-in of a deleted video call connection"
                );
            }
        }
        Ok(())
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

/// Table name for `ProjectSMTPConfig` (`#14452` Finding 3).
pub const PROJECT_SMTP_CONFIG_TABLE: &str = "ProjectSMTPConfig";

/// Validates `ProjectSMTPConfig.amazonSesRoleArn` on create/update and resets
/// `sendingHealth` when credentials change (`#14452` Finding 3).
#[derive(Debug, Clone, Copy, Default)]
pub struct ProjectSmtpConfigSesRoleHooks;

fn validate_project_smtp_ses_role(data: &Map<String, Value>) -> Result<(), DbError> {
    if let Some(arn) = non_empty_field_str(data, "amazonSesRoleArn") {
        if !is_valid_aws_iam_role_arn(arn) {
            return Err(DbError::BadData(format!(
                "Invalid Amazon SES IAM Role ARN \"{arn}\". Expected an ARN like arn:aws:iam::123456789012:role/oneuptime-ses."
            )));
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for ProjectSmtpConfigSesRoleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_project_smtp_ses_role(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_project_smtp_ses_role(&update_by.data)?;
        let credential_changed = [
            "hostname",
            "port",
            "username",
            "password",
            "clientId",
            "clientSecret",
            "tokenUrl",
            "amazonSesAccessKeyId",
            "amazonSesSecretAccessKey",
            "amazonSesRoleArn",
            "amazonSesRegion",
            "sendgridApiKey",
            "mailgunApiKey",
            "postmarkServerToken",
            "resendApiKey",
        ]
        .iter()
        .any(|col| update_by.data.contains_key(*col));
        if credential_changed && !update_by.data.contains_key("sendingHealth") {
            update_by
                .data
                .insert("sendingHealth".to_owned(), Value::Null);
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Registers the hooks of every model this crate owns into `registry`.
pub fn register_model_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    for (table, hooks) in model_hooks() {
        registry.register(table, hooks)?;
    }
    registry.register_additional(
        PROJECT_SMTP_CONFIG_TABLE,
        Arc::new(ProjectSmtpConfigSesRoleHooks),
    )?;
    registry.register_additional(
        VIDEO_CALL_CONNECTION_TABLE,
        Arc::new(VideoCallConnectionOAuthRevocationHooks::from_env()),
    )?;
    registry.register_additional(
        INCIDENT_VIDEO_CALL_TABLE,
        Arc::new(VideoCallCreateHooks::for_incidents()),
    )?;
    registry.register_additional(
        ALERT_VIDEO_CALL_TABLE,
        Arc::new(VideoCallCreateHooks::for_alerts()),
    )?;
    Ok(())
}

#[cfg(test)]
mod model_hooks_unit_tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::{Json, Router};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn str_field_zoom_revoke_errors_and_default_hooks(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // str_field with wrapped {"value": "..."} and blank/non-string
        let mut map = Map::new();
        map.insert("wrapped".to_owned(), json!({ "value": "  trimmed  " }));
        map.insert("blank".to_owned(), json!({ "value": "   " }));
        map.insert("num".to_owned(), json!(7));
        assert_eq!(non_empty_field_str(&map, "wrapped"), Some("trimmed"));
        assert_eq!(non_empty_field_str(&map, "blank"), None);
        assert_eq!(non_empty_field_str(&map, "num"), None);

        // VideoCallConnectionOAuthRevocationHooks::default()
        let _def_hooks = VideoCallConnectionOAuthRevocationHooks::default();

        // Zoom OAuth revocation error paths: missing refreshToken, refresh HTTP error,
        // refresh missing access_token, and revoke HTTP error!
        let mode = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/oauth/token",
                any({
                    let mode = Arc::clone(&mode);
                    move || {
                        let mode = Arc::clone(&mode);
                        async move {
                            match mode.load(Ordering::SeqCst) {
                                0 => (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({ "error": "invalid_grant" })),
                                ),
                                1 => (StatusCode::OK, Json(json!({ "token_type": "bearer" }))),
                                _ => (
                                    StatusCode::OK,
                                    Json(json!({ "access_token": "fresh-zoom-tok" })),
                                ),
                            }
                        }
                    }
                }),
            )
            .route(
                "/oauth/revoke",
                any(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "zoom revoke failed") }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let hooks = VideoCallConnectionOAuthRevocationHooks {
            zoom_client_id: Some("cid".to_owned()),
            zoom_client_secret: Some("csec".to_owned()),
            zoom_token_url: format!("{base}/oauth/token"),
            zoom_revoke_url: format!("{base}/oauth/revoke"),
            google_revoke_url: "http://127.0.0.1:1/revoke".to_owned(),
        };

        // 1. Expired access token + missing refreshToken
        let row_no_ref = json!({
            "accessToken": "old-tok",
            "tokenExpiresAt": "2000-01-01T00:00:00Z"
        });
        assert!(hooks
            .revoke_at_provider("Zoom", &row_no_ref)
            .await
            .is_err_and(|e| e.contains("Missing Zoom refreshToken")));

        // 2. Expired access token + refresh HTTP 400
        let row_exp = json!({
            "accessToken": "old-tok",
            "refreshToken": "ref-1",
            "tokenExpiresAt": "2000-01-01T00:00:00Z"
        });
        mode.store(0, Ordering::SeqCst);
        assert!(hooks
            .revoke_at_provider("Zoom", &row_exp)
            .await
            .is_err_and(|e| e.contains("HTTP 400")));

        // 3. Expired access token + refresh response missing access_token
        mode.store(1, Ordering::SeqCst);
        assert!(hooks
            .revoke_at_provider("Zoom", &row_exp)
            .await
            .is_err_and(|e| e.contains("missing access_token")));

        // 4. Expired access token + refresh ok + revoke HTTP 500
        mode.store(2, Ordering::SeqCst);
        assert!(hooks
            .revoke_at_provider("Zoom", &row_exp)
            .await
            .is_err_and(|e| e.contains("Zoom revoke returned HTTP 500")));

        srv.abort();

        // Live-PG IncomingCallPolicy hooks: invalid repeatPolicyIfNoOneAnswersTimes, missing workspace group ID,
        // and policy deletion releasing child + legacy Twilio phone numbers!
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let inc_table =
            find_table("IncomingCallPolicy").ok_or("IncomingCallPolicy table missing")?;
        let inc_hooks = IncomingCallPolicyHooks;
        let mut bad_repeat = Map::new();
        bad_repeat.insert("repeatPolicyIfNoOneAnswersTimes".to_owned(), json!(99));
        let err_rep = inc_hooks
            .on_before_create(
                HookContext {
                    service: &service,
                    table: inc_table,
                },
                CreateBy::new(bad_repeat, InteractionProps::root()),
            )
            .await;
        assert!(err_rep.is_err_and(|e| e.to_string().contains("between 1 and 5")));

        let wug_table =
            find_table("WorkspaceUserGroup").ok_or("WorkspaceUserGroup table missing")?;
        let wug_hooks = WorkspaceUserGroupHooks;
        let mut empty_wug = Map::new();
        empty_wug.insert("workspaceType".to_owned(), json!("Slack"));
        empty_wug.insert("workspaceGroupId".to_owned(), json!("   "));
        let err_wug = wug_hooks
            .on_before_create(
                HookContext {
                    service: &service,
                    table: wug_table,
                },
                CreateBy::new(empty_wug, InteractionProps::root()),
            )
            .await;
        assert!(err_wug.is_err_and(|e| e.to_string().contains("Workspace Group ID is required")));

        // Seed Project + ProjectCallSMSConfig + IncomingCallPolicy + IncomingCallPolicyPhoneNumber and call release_twilio_numbers_for_policy
        let project_id = Uuid::new_v4();
        let cfg_id = Uuid::new_v4();
        let policy_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'MH Proj', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project_id)
        .bind(format!("mh-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ProjectCallSMSConfig"
               ("_id", "projectId", "name", "slug", "providerType", "usedFor",
                "isProjectDefault", "isProjectDefaultForCalls", "isProjectDefaultForSms", "failingNoticeSentToOwners",
                "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Cfg', $3, 'Twilio', 'Calls and SMS', FALSE, FALSE, FALSE, FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(cfg_id)
        .bind(project_id)
        .bind(format!("cfg-{}", cfg_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncomingCallPolicy"
               ("_id", "projectId", "name", "slug", "callProviderPhoneNumberId", "projectCallSMSConfigId", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Pol', $3, 'PN_LEGACY_1', $4, NOW(), NOW(), 1)"#,
        )
        .bind(policy_id)
        .bind(project_id)
        .bind(format!("pol-{}", policy_id.simple()))
        .bind(cfg_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncomingCallPolicyPhoneNumber"
               ("_id", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId", "phoneNumber", "callProviderPhoneNumberId", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, '+15550001111', 'PN_CHILD_1', NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(policy_id)
        .bind(cfg_id)
        .execute(&pool)
        .await?;
        release_twilio_numbers_for_policy(&pool, &service, policy_id).await?;
        let remaining_children: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "IncomingCallPolicyPhoneNumber" WHERE "incomingCallPolicyId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(policy_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(remaining_children, 0);

        // Non-integer repeatPolicyIfNoOneAnswersTimes rejected cleanly
        let mut non_int_icp = Map::new();
        non_int_icp.insert(
            "repeatPolicyIfNoOneAnswersTimes".to_owned(),
            json!("not-a-number"),
        );
        let icp_table = find_table("IncomingCallPolicy").ok_or("IncomingCallPolicy")?;
        let non_int_err = IncomingCallPolicyHooks
            .on_before_create(
                HookContext {
                    service: &service,
                    table: icp_table,
                },
                CreateBy::new(non_int_icp, InteractionProps::root()),
            )
            .await;
        assert!(non_int_err
            .is_err_and(|e| e.to_string().contains("must be an integer between 1 and 5")));

        // Seed another IncomingCallPolicyPhoneNumber and call release_twilio_numbers_for_call_sms_config
        sqlx::query(
            r#"INSERT INTO "IncomingCallPolicyPhoneNumber"
               ("_id", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId", "phoneNumber", "callProviderPhoneNumberId", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, '+15550002222', 'PN_CHILD_2', NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(policy_id)
        .bind(cfg_id)
        .execute(&pool)
        .await?;
        release_twilio_numbers_for_call_sms_config(&pool, &service, cfg_id).await?;
        let remaining_for_cfg: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "IncomingCallPolicyPhoneNumber" WHERE "projectCallSMSConfigId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(cfg_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(remaining_for_cfg, 0);

        Ok(())
    }
}
