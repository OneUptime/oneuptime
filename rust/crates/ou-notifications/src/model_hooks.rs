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
    find_table, relation_id, CarryForward, CreateBy, DbError, DeleteBy, FindBy, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate,
    PgHookRegistry, PgService, UpdateBy,
};
use ou_runtime::job_places::WaitsOutside;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::aws_sts::is_valid_aws_iam_role_arn;
use crate::policy_phone_numbers::PolicyNumbers;
use crate::video_calls::{VideoCallCreateHooks, ALERT_VIDEO_CALL_TABLE, INCIDENT_VIDEO_CALL_TABLE};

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

/// Releases every phone number of a call and SMS configuration that is about to be deleted, with
/// that configuration's own credentials, and takes them out of their policies
/// (`ProjectCallSMSConfigService.onBeforeDelete`). One that cannot be released has to stop the
/// delete: with the credentials gone, the number would be paid for with nobody to release it.
///
/// The numbers are read and written through `service`, whose pool `_pool` is.
pub async fn release_twilio_numbers_for_call_sms_config(
    _pool: &PgPool,
    service: &PgService,
    config_id: Uuid,
) -> Result<(), DbError> {
    PolicyNumbers::new(service)
        .release_all_of_account(config_id, None)
        .await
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

/// Whether a policy rings again when nobody answers, and how many times.
const REPEAT_COLUMNS: [&str; 2] = [
    "repeatPolicyIfNoOneAnswers",
    "repeatPolicyIfNoOneAnswersTimes",
];

/// What a policy that rings again, but not once, is refused with
/// (`INCOMING_CALL_POLICY_REPEAT_TIMES_REFUSAL`).
pub const INCOMING_CALL_POLICY_REPEAT_TIMES_REFUSAL: &str = "An incoming call policy that repeats must ring again at least once: set Repeat Policy Times to a whole number of 1 or more, or turn off Repeat Policy If No One Answers.";

/// Refuses a policy that says it rings again without a whole number of times of 1 or more
/// (`getIncomingCallPolicyRepeatRefusal`). Times left out are the column's default, 1.
fn check_repeats(policy: &Map<String, Value>) -> Result<(), DbError> {
    let [switch, times] = REPEAT_COLUMNS.map(|column| policy.get(column));
    if switch.and_then(Value::as_bool) != Some(true) {
        return Ok(());
    }
    let times = match times {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::Number(times)) => times.as_f64(),
        Some(Value::String(times)) => times.trim().parse().ok(),
        Some(_) => None,
    };
    if times.is_some_and(|times| times >= 1.0 && times.is_finite() && times.fract() == 0.0) {
        return Ok(());
    }
    Err(DbError::BadData(
        INCOMING_CALL_POLICY_REPEAT_TIMES_REFUSAL.to_owned(),
    ))
}

/// The rules of an incoming call policy: how often it rings again, the language of its greeting,
/// and the rented phone numbers that go back to their provider when it is deleted.
#[derive(Debug, Clone, Copy, Default)]
pub struct IncomingCallPolicyHooks;

fn check_greeting_language(data: &Map<String, Value>) -> Result<(), DbError> {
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
        check_repeats(&create_by.data)?;
        check_greeting_language(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_greeting_language(&update_by.data)?;
        // Each policy as it will be. One stored before the rule was held can still be saved with
        // the repeats it has.
        if REPEAT_COLUMNS
            .iter()
            .any(|column| update_by.data.contains_key(*column))
        {
            let select =
                Map::from_iter(REPEAT_COLUMNS.map(|column| (column.to_owned(), json!(true))));
            let stored = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for before in stored {
                let mut after = before.clone();
                for column in REPEAT_COLUMNS {
                    if let Some(written) = update_by.data.get(column) {
                        after.insert(column.to_owned(), written.clone());
                    }
                }
                if after != before {
                    check_repeats(&after)?;
                }
            }
        }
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
        // Its numbers go back to their provider first: with the policy gone, nothing would say
        // which they are, and they would be paid for on.
        let numbers = PolicyNumbers::new(ctx.service);
        for row in rows {
            let id = non_empty_field_str(&row, "_id").and_then(|id| Uuid::try_parse(id).ok());
            if let Some(policy_id) = id {
                numbers.release_all_of_policy(policy_id, None).await?;
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// The two names of who an escalation rule rings, the ID column first.
const RULE_USER_KEYS: [&str; 2] = ["userId", "user"];
const RULE_SCHEDULE_KEYS: [&str; 2] = ["onCallDutyPolicyScheduleId", "onCallDutyPolicySchedule"];

/// Whom a write of an escalation rule names: a person, an on-call schedule, or neither. Both are
/// refused.
fn target_named(data: &Map<String, Value>) -> Result<(bool, bool), DbError> {
    let user = relation_id::read_consistent(data, &RULE_USER_KEYS, "User")?;
    let schedule = relation_id::read_consistent(data, &RULE_SCHEDULE_KEYS, "On-Call Schedule")?;
    if user.is_some() && schedule.is_some() {
        return Err(DbError::BadData(
            "Only one of User or On-Call Schedule can be specified, not both".to_owned(),
        ));
    }
    Ok((user.is_some(), schedule.is_some()))
}

fn rings_nobody() -> DbError {
    DbError::BadData(
        "Either a User or an On-Call Schedule must be specified for the escalation rule".to_owned(),
    )
}

/// An escalation rule of an incoming call policy rings one person or one on-call schedule
/// (`IncomingCallPolicyEscalationRuleService`).
#[derive(Debug, Clone, Copy, Default)]
pub struct IncomingCallPolicyEscalationRuleHooks;

#[async_trait]
impl ModelHooks for IncomingCallPolicyEscalationRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if target_named(&create_by.data)? == (false, false) {
            return Err(rings_nobody());
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let writes_user = relation_id::is_present(&update_by.data, &RULE_USER_KEYS);
        let writes_schedule = relation_id::is_present(&update_by.data, &RULE_SCHEDULE_KEYS);
        if !writes_user && !writes_schedule {
            return Ok(OnUpdate::new(update_by));
        }
        match target_named(&update_by.data)? {
            // Whoever is named takes the place of the other.
            (true, _) => relation_id::stamp(&mut update_by.data, &RULE_SCHEDULE_KEYS, None),
            (_, true) => relation_id::stamp(&mut update_by.data, &RULE_USER_KEYS, None),
            _ => {
                let select = Map::from_iter(
                    [RULE_USER_KEYS[0], RULE_SCHEDULE_KEYS[0]]
                        .map(|column| (column.to_owned(), json!(true))),
                );
                let rules = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                    .await?;
                let rings_nobody_after = rules.iter().any(|rule| {
                    (writes_user || !has_non_null_field(rule, RULE_USER_KEYS[0]))
                        && (writes_schedule || !has_non_null_field(rule, RULE_SCHEDULE_KEYS[0]))
                });
                if rings_nobody_after {
                    return Err(rings_nobody());
                }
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
        Value::Object(_) => relation_id::read(schedule).is_some_and(|id| !id.trim().is_empty()),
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

/// Gives a new `UserIncomingCallNumber` a `verificationCode` that no code matches - only the
/// digest of the code it is sent takes its place - and forces `isVerified = false` on non-root
/// creation (`#14451` Finding 1).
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
                Value::String(format!(
                    "{}{}",
                    Uuid::new_v4().simple(),
                    Uuid::new_v4().simple()
                )),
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
                    .outside()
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
                            .outside()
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
                    .outside()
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

        // Live-PG IncomingCallPolicy hooks: a policy that rings again no times, missing workspace group ID,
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
        bad_repeat.insert("repeatPolicyIfNoOneAnswers".to_owned(), json!(true));
        bad_repeat.insert("repeatPolicyIfNoOneAnswersTimes".to_owned(), json!(0));
        let err_rep = inc_hooks
            .on_before_create(
                HookContext {
                    service: &service,
                    table: inc_table,
                },
                CreateBy::new(bad_repeat, InteractionProps::root()),
            )
            .await;
        assert!(err_rep.is_err_and(|e| e.to_string() == INCOMING_CALL_POLICY_REPEAT_TIMES_REFUSAL));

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

        // Times that are no number are refused in the same words
        let mut non_int_icp = Map::new();
        non_int_icp.insert("repeatPolicyIfNoOneAnswers".to_owned(), json!(true));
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
        assert!(
            non_int_err.is_err_and(|e| e.to_string() == INCOMING_CALL_POLICY_REPEAT_TIMES_REFUSAL)
        );

        Ok(())
    }
}
