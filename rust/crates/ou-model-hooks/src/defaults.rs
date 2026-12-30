//! Create defaults and create/update validation hooks (`#14404` & `#14405`).
//!
//! All hooks in this module are registered via [`PgHookRegistry::register_additional`]
//! so they layer cleanly alongside table-specific hooks owned by other crates.

use crate::cache_generations::{bump_cache_generations, DEFAULT_GENERATION_TTL};
use crate::column_writers::{column_permissions, column_write_refusal, holds_column_permission};
use crate::custom_fields;
use crate::deps::HookCache;
use crate::js;
use crate::project_default_row::ProjectDefaultRow;
use crate::ModelHookDeps;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, resolve_reference_ids, CreateBy, DatabaseRequestType, DbError, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry,
    PgRow, UpdateBy,
};
#[cfg(test)]
use ou_security::disposable_email::DISPOSABLE_EMAIL_SIGN_UP_MESSAGE;
#[cfg(test)]
use ou_security::email_domain_blocklist::BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE;
use rand::Rng;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

mod auto_remediation_rule;
mod calendar_feed;
mod custom_field_mapping;
mod custom_field_value_validator;
mod incoming_request_secret;
mod inventory_item;
mod measurements;
mod network_device_role;
mod on_call_rule;
mod postmortem_rule;
mod recording_rule;
mod user_notification_rule;
mod validations_and_guards;

use auto_remediation_rule::AutoRemediationRuleHooks;
use calendar_feed::ScheduledMaintenanceCalendarFeedHooks;
pub use calendar_feed::SCHEDULED_MAINTENANCE_CALENDAR_FEED_EXISTS_MESSAGE;
pub(crate) use custom_field_mapping::{fields_that_copy, rename_copied_monitor_field};
use custom_field_mapping::{
    CustomFieldMappingHooks, CustomFieldMappingTargetHooks, MonitorCustomFieldPropagationHooks,
    MAPPING_TARGETS,
};
pub(crate) use custom_field_value_validator::quote_str;
pub use custom_field_value_validator::{
    validate_custom_field_values, value_refusal, CustomFieldDefinition,
    CustomFieldValueValidationError,
};
use incoming_request_secret::IncomingRequestSecretHooks;
pub use incoming_request_secret::{
    incoming_request_secret_policy_cache_key, INCOMING_REQUEST_SECRET_POLICY_NAMESPACE,
};
use inventory_item::InventoryItemHooks;
use measurements::{MeasurementHooks, MEASUREMENT_SPECS};
use network_device_role::NetworkDeviceRoleHooks;
pub use network_device_role::NETWORK_DEVICE_ROLE_ICONS;
use on_call_rule::{OnCallRuleHooks, OnCallRuleKind};
use postmortem_rule::PostmortemRuleHooks;
use recording_rule::RecordingRuleHooks;
use user_notification_rule::UserNotificationRuleHooks;
use validations_and_guards::{
    BlockedEmailDomains, CodeRepositoryHooks, MonitorSecretTotpHooks, MonitorStepLimitHooks,
    MonitorTestHooks, TeamBuiltInProtectionHooks, TeamOwnerBuiltInGuardHooks, UserEmailChangeHooks,
    UserNotificationSettingHooks,
};
pub(crate) use validations_and_guards::{PENDING_EMAIL, PENDING_EMAIL_EXPIRES};

/// Maximum steps allowed on a `Monitor` or `MonitorTest` (`MAX_MONITOR_STEPS`).
pub const MAX_MONITOR_STEPS: usize = 100;

/// How many monitor tests a project runs in [`MONITOR_TEST_WINDOW_IN_MINUTES`].
const MAX_MONITOR_TESTS_PER_PROJECT_IN_WINDOW: u64 = 30;

/// How long a project's runs of monitor tests are counted together, from the first one on.
const MONITOR_TEST_WINDOW_IN_MINUTES: u64 = 10;

/// Notification contact tables requiring a `verificationCode` on create.
pub const VERIFICATION_CODE_TABLES: &[&str] = &[
    "UserEmail",
    "UserSMS",
    "UserCall",
    "UserWhatsApp",
    "UserTelegram",
    "UserIncomingCallNumber",
];

/// Recording rule tables needing `outputMetricName` defaulted when omitted.
pub const RECORDING_RULE_TABLES: &[&str] = &[
    "MetricRecordingRule",
    "LogRecordingRule",
    "TraceRecordingRule",
];

/// Registers all Wave 4G create-default, custom-field option-rename, and validation hooks
/// using `register_additional`.
pub fn register_wave4_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    registry.register_additional(
        "IoTDeviceCredential",
        Arc::new(IoTDeviceCredentialHooks {
            postgres: deps.postgres.clone(),
            cache: deps.cache.clone(),
        }),
    )?;
    registry.register_additional("NetworkDeviceRole", Arc::new(NetworkDeviceRoleHooks))?;
    registry.register_additional("InventoryItem", Arc::new(InventoryItemHooks))?;
    registry.register_additional(
        "IncomingRequestSecret",
        Arc::new(IncomingRequestSecretHooks {
            cache: deps.cache.clone(),
        }),
    )?;
    registry.register_additional("AIAgent", Arc::new(AIAgentHooks))?;
    registry.register_additional(
        "Probe",
        Arc::new(ComponentKeyGuardHooks {
            component: "a probe",
        }),
    )?;
    registry.register_additional(
        "Runner",
        Arc::new(ComponentKeyGuardHooks {
            component: "a Runner",
        }),
    )?;
    for &spec in MEASUREMENT_SPECS {
        registry.register_additional(spec.table_name, Arc::new(MeasurementHooks { spec }))?;
    }
    registry.register_additional(
        "ScheduledMaintenanceCalendarFeed",
        Arc::new(ScheduledMaintenanceCalendarFeedHooks),
    )?;
    for &table in VERIFICATION_CODE_TABLES {
        registry.register_additional(table, Arc::new(VerificationCodeDefaultHooks))?;
    }
    registry.register_additional(
        "CustomNotificationChannel",
        Arc::new(CustomNotificationChannelHooks),
    )?;
    for &table in RECORDING_RULE_TABLES {
        registry.register_additional(table, Arc::new(RecordingRuleHooks))?;
    }

    for kind in custom_fields::KINDS {
        registry.register_additional(kind.fields, Arc::new(CustomFieldMappingHooks))?;
    }

    registry.register_additional("Monitor", Arc::new(MonitorStepLimitHooks))?;
    registry.register_additional("Monitor", Arc::new(MonitorCustomFieldPropagationHooks))?;
    for &target in MAPPING_TARGETS {
        registry.register_additional(
            target.target_table,
            Arc::new(CustomFieldMappingTargetHooks { target }),
        )?;
    }
    registry.register_additional(
        "MonitorTest",
        Arc::new(MonitorTestHooks {
            cache: deps.cache.clone(),
        }),
    )?;
    registry.register_additional("MonitorSecret", Arc::new(MonitorSecretTotpHooks))?;
    registry.register_additional("UserNotificationRule", Arc::new(UserNotificationRuleHooks))?;
    registry.register_additional(
        "UserNotificationSetting",
        Arc::new(UserNotificationSettingHooks),
    )?;
    for (table, kind) in [
        ("AlertOnCallRule", OnCallRuleKind::ALERT),
        ("IncidentOnCallRule", OnCallRuleKind::INCIDENT),
        ("AlertEpisodeOnCallRule", OnCallRuleKind::EPISODE),
        ("IncidentEpisodeOnCallRule", OnCallRuleKind::EPISODE),
    ] {
        registry.register_additional(
            table,
            Arc::new(OnCallRuleHooks {
                kind,
                handoff: deps.ai_first_responder_handoff.clone(),
                run_feed: deps.on_call_run_feed.clone(),
            }),
        )?;
    }
    registry.register_additional("AutoRemediationRule", Arc::new(AutoRemediationRuleHooks))?;
    registry.register_additional("AIPostmortemRule", Arc::new(PostmortemRuleHooks))?;
    registry.register_additional("CodeRepository", Arc::new(CodeRepositoryHooks))?;
    registry.register_additional(
        "Team",
        Arc::new(TeamBuiltInProtectionHooks {
            enterprise_features: deps.enterprise_features.clone(),
        }),
    )?;
    registry.register_additional("TeamOwnerUser", Arc::new(TeamOwnerBuiltInGuardHooks))?;
    registry.register_additional("TeamOwnerTeam", Arc::new(TeamOwnerBuiltInGuardHooks))?;
    registry.register_additional(
        "User",
        Arc::new(UserEmailChangeHooks {
            cache: deps.cache.clone(),
            blocked_email_domains: BlockedEmailDomains::default(),
        }),
    )?;
    Ok(())
}

// ============================================================================
// Shared helpers
// ============================================================================

pub(super) fn extract_str(val: Option<&Value>) -> Option<String> {
    let v = val?;
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(map) => map
            .get("value")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        _ => None,
    }
}

pub(super) fn is_missing_str(val: Option<&Value>) -> bool {
    extract_str(val).is_none_or(|s| s.trim().is_empty())
}

/// The records a list names, each once, whether by id or as records.
fn records_named(list: &Value) -> HashSet<String> {
    let ids = resolve_reference_ids(list).into_iter();
    ids.map(|id| js::trim(&id).to_lowercase()).collect()
}

fn generate_random_hex_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill(&mut bytes);
    hex::encode(bytes)
}

/// Checks whether `value` is a repository-shipped placeholder key (`ComponentKeyWrite.ts`).
pub fn is_shipped_secret_value(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower == "secret"
        || lower == "changeme"
        || lower == "please-change-this-to-random-value"
        || lower.starts_with("please-change-this")
        || lower.contains("change-this-to-random-value")
}

fn component_key_refusal(component: &str) -> String {
    format!(
        "This key is a value the OneUptime repository ships (\"secret\", a \"please-change-this-to-random-value\" placeholder from config.example.env, or a blank key), which is public, so it is not stored as {component}'s key. Leave the key out to have OneUptime make one, or use a long random value."
    )
}

fn assert_created_component_key(key: Option<&Value>, component: &str) -> Result<(), DbError> {
    let Some(text) = extract_str(key) else {
        return Err(DbError::BadData(component_key_refusal(component)));
    };
    if is_shipped_secret_value(&text) {
        return Err(DbError::BadData(component_key_refusal(component)));
    }
    Ok(())
}

fn assert_updated_component_key(data: &PgRow, component: &str) -> Result<(), DbError> {
    if let Some(val) = data.get("key") {
        assert_created_component_key(Some(val), component)?;
    }
    Ok(())
}

/// Counts steps in a `MonitorSteps` wire object (`MonitorStepLimit.countSteps`).
pub fn count_monitor_steps(monitor_steps: Option<&Value>) -> usize {
    let Some(val) = monitor_steps else {
        return 0;
    };
    let arr = val
        .get("value")
        .and_then(|v| v.get("monitorStepsInstanceArray"))
        .or_else(|| val.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array);
    arr.map_or(0, Vec::len)
}

pub(super) fn assert_monitor_step_limit(monitor_steps: Option<&Value>) -> Result<(), DbError> {
    let count = count_monitor_steps(monitor_steps);
    if count > MAX_MONITOR_STEPS {
        return Err(DbError::BadData(format!(
            "A monitor can have at most {MAX_MONITOR_STEPS} steps, and this one has {count}. Split the checks across more monitors."
        )));
    }
    Ok(())
}

pub(super) fn project_id_of(data: &PgRow, props: &InteractionProps) -> Option<String> {
    data.get("projectId")
        .and_then(relation_id::read)
        .or_else(|| data.get("project").and_then(relation_id::read))
        .or_else(|| props.normalized_tenant_id())
}

// ============================================================================
// Part A: Missing NOT NULL create defaults (#14404)
// ============================================================================

/// Cache generation namespace matching `IoTDeviceCredentialService.ts` and
/// `ou-ingest/src/pg_key_store.rs` (`IOT_DEVICE_CREDENTIAL_GENERATION_NAMESPACE`).
const IOT_DEVICE_CREDENTIAL_GENERATION_NAMESPACE: &str = "iot-device-credential-generation";

#[derive(Clone, Default)]
struct IoTDeviceCredentialHooks {
    postgres: Option<PgPool>,
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for IoTDeviceCredentialHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IoTDeviceCredentialHooks")
            .field("postgres", &self.postgres.is_some())
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl IoTDeviceCredentialHooks {
    async fn forget_credentials(&self, ids: &[Uuid]) {
        if let Some(cache) = &self.cache {
            bump_cache_generations(
                cache.as_ref(),
                IOT_DEVICE_CREDENTIAL_GENERATION_NAMESPACE,
                ids.iter().map(|id| id.to_string().to_ascii_lowercase()),
                DEFAULT_GENERATION_TTL,
            )
            .await;
        }
    }
}

#[async_trait]
impl ModelHooks for IoTDeviceCredentialHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // Always server-generate `secretKey` (`IoTDeviceCredentialService.ts:116`):
        // computed columns are skipped by create-ACL checks, so a client-supplied
        // value would otherwise survive verbatim.
        create_by.data.insert(
            "secretKey".to_string(),
            Value::String(Uuid::new_v4().to_string()),
        );

        // Normalize `iotFleet` / `iotFleetId` relation into `iotFleetId`.
        let iot_fleet_id = create_by
            .data
            .get("iotFleetId")
            .and_then(relation_id::read)
            .or_else(|| create_by.data.get("iotFleet").and_then(relation_id::read));
        if let Some(ref fleet_id) = iot_fleet_id {
            if create_by.data.get("iotFleetId").is_none_or(Value::is_null) {
                create_by
                    .data
                    .insert("iotFleetId".to_string(), Value::String(fleet_id.clone()));
            }
        }

        let project_id = create_by
            .props
            .normalized_tenant_id()
            .or_else(|| create_by.data.get("projectId").and_then(relation_id::read));

        if let (Some(pool), Some(project_str), Some(fleet_str)) = (
            &self.postgres,
            project_id.as_deref(),
            iot_fleet_id.as_deref(),
        ) {
            if let (Ok(project_uuid), Ok(fleet_uuid)) =
                (Uuid::parse_str(project_str), Uuid::parse_str(fleet_str))
            {
                // Cross-tenant fleet ownership check (`validateFleetBelongsToProject`).
                let owns_fleet: Option<i32> = sqlx::query_scalar(
                    r#"SELECT 1 FROM "IoTFleet"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(fleet_uuid)
                .bind(project_uuid)
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
                if owns_fleet.is_none() {
                    return Err(DbError::BadData(
                        "IoT Fleet not found in this project.".to_string(),
                    ));
                }

                // Byte-exact duplicate guard (`validateDeviceIdIsUnique`, `#16630`):
                // case-sensitive comparison so distinct device IDs differing only in
                // case remain allowed while exact duplicates in the fleet are rejected.
                if let Some(external_id) = create_by
                    .data
                    .get("externalId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let existing: i64 = sqlx::query_scalar(
                        r#"SELECT COUNT(*) FROM "IoTDeviceCredential"
                           WHERE "projectId" = $1
                             AND "iotFleetId" = $2
                             AND "externalId" = $3
                             AND "deletedAt" IS NULL"#,
                    )
                    .bind(project_uuid)
                    .bind(fleet_uuid)
                    .bind(external_id)
                    .fetch_one(pool)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?;
                    if existing > 0 {
                        return Err(DbError::BadData(
                            "A device with this Device ID is already registered in this fleet."
                                .to_string(),
                        ));
                    }
                }
            }
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.forget_credentials(updated_ids).await;
        Ok(())
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.forget_credentials(deleted_ids).await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.forget_credentials(deleted_ids).await;
        Ok(())
    }
}

/// A project has one default AI agent: the one it runs on unless told otherwise.
const AI_AGENT_DEFAULT: ProjectDefaultRow = ProjectDefaultRow::new("isDefault");

/// Whether the caller may read an AI agent's key (`ProjectOwner` / `ProjectAdmin`).
pub fn may_read_ai_agent_key(props: &InteractionProps, project_id: Option<&str>) -> bool {
    holds_column_permission(
        props,
        project_id,
        "AIAgent",
        "key",
        DatabaseRequestType::Read,
    )
}

/// Choosing an AI agent's authentication key on create is equivalent to knowing it and allows
/// authenticating to `/api/ai-agent-data/*` as that agent. Only callers permitted to read
/// `AIAgent.key` may supply one; everyone else receives a server-generated key omitted from the
/// create response.
fn assert_may_choose_ai_agent_key(
    key: Option<&Value>,
    props: &InteractionProps,
    project_id: Option<&str>,
) -> Result<(), DbError> {
    let chosen = match key {
        Some(Value::String(text)) => !js::trim(text).is_empty(),
        None | Some(Value::Null) => false,
        Some(_) => true,
    };
    if !chosen || may_read_ai_agent_key(props, project_id) {
        return Ok(());
    }
    Err(DbError::BadData(column_write_refusal(
        DatabaseRequestType::Create,
        "AIAgent",
        "key",
        &column_permissions("AIAgent", "key", DatabaseRequestType::Read),
    )))
}

#[derive(Debug, Default)]
struct AIAgentHooks;

#[async_trait]
impl ModelHooks for AIAgentHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = project_id_of(&create_by.data, &create_by.props);
        assert_may_choose_ai_agent_key(
            create_by.data.get("key"),
            &create_by.props,
            project_id.as_deref(),
        )?;
        if is_missing_str(create_by.data.get("key")) {
            create_by
                .data
                .insert("key".to_string(), Value::String(Uuid::new_v4().to_string()));
        }
        assert_created_component_key(create_by.data.get("key"), "an AI agent")?;
        if is_missing_str(create_by.data.get("aiAgentVersion")) {
            create_by.data.insert(
                "aiAgentVersion".to_string(),
                Value::String("1.0.0".to_string()),
            );
        }
        if !create_by.data.contains_key("isDefault") {
            create_by
                .data
                .insert("isDefault".to_string(), Value::Bool(true));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        AI_AGENT_DEFAULT.after_create(&ctx, &created).await?;
        let project_id = created
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| on_create.create_by.props.normalized_tenant_id());
        if !may_read_ai_agent_key(&on_create.create_by.props, project_id.as_deref()) {
            created.remove("key");
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        assert_updated_component_key(&update_by.data, "an AI agent")?;
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        AI_AGENT_DEFAULT
            .after_update(&ctx, &on_update.update_by, updated_ids)
            .await
    }
}

#[derive(Debug)]
struct ComponentKeyGuardHooks {
    component: &'static str,
}

#[async_trait]
impl ModelHooks for ComponentKeyGuardHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(val) = create_by.data.get("key") {
            if !val.is_null() {
                assert_created_component_key(Some(val), self.component)?;
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        assert_updated_component_key(&update_by.data, self.component)?;
        Ok(OnUpdate::new(update_by))
    }
}

/// Gives a new contact a `verificationCode` that no code matches (Node's
/// `Text.generateRandomText(64)`): only the digest of the code it is sent takes its place.
#[derive(Debug, Default)]
struct VerificationCodeDefaultHooks;

#[async_trait]
impl ModelHooks for VerificationCodeDefaultHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_missing_str(create_by.data.get("verificationCode")) {
            create_by.data.insert(
                "verificationCode".to_string(),
                Value::String(generate_random_hex_secret()),
            );
        }
        Ok(OnCreate::new(create_by))
    }
}

/// A custom notification channel's name, trimmed, refused when nothing is left
/// (Node's `CustomNotificationChannelService.readName`).
fn read_custom_channel_name(value: Option<&Value>) -> Result<String, DbError> {
    let trimmed = value
        .and_then(Value::as_str)
        .map(js::trim)
        .unwrap_or_default();
    if trimmed.is_empty() {
        return Err(DbError::BadData(
            "A name is required: it is what people see in their notification methods and on-call rules."
                .to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Refuses a custom notification channel name already held by another channel, compared without
/// regard to case and naming the holder where the caller may read it (Node's
/// `CustomNotificationChannelService.assertNameIsFree`, `#15810`).
async fn assert_custom_channel_name_is_free(
    ctx: &HookContext<'_>,
    name: &str,
    except_ids: &[String],
    props: &InteractionProps,
) -> Result<(), DbError> {
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("name".to_string(), Value::Bool(true));
    let found = ctx
        .service
        .find_by(
            ctx.table,
            Map::new(),
            Some(&select),
            None,
            0,
            ou_wire::LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let expected = name.to_lowercase();
    let taken = found.rows.into_iter().find(|row| {
        let row_id = row.get("_id").and_then(Value::as_str).unwrap_or_default();
        let row_name = row.get("name").and_then(Value::as_str).unwrap_or_default();
        !except_ids.iter().any(|id| id.eq_ignore_ascii_case(row_id))
            && js::trim(row_name).to_lowercase() == expected
    });
    if let Some(taken) = taken {
        let holder_id = taken
            .get("_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        let taken_by = ctx
            .service
            .taken_by(ctx.table, holder_id, false, props)
            .await;
        return Err(DbError::NameTaken {
            message: format!(
                "A custom channel named {name} already exists. Give this one another name, so people can tell them apart."
            ),
            key_columns: vec!["name".to_string()],
            constraint: None,
            taken_by: Some(Box::new(taken_by)),
        });
    }
    Ok(())
}

#[derive(Debug, Default)]
struct CustomNotificationChannelHooks;

#[async_trait]
impl ModelHooks for CustomNotificationChannelHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = read_custom_channel_name(create_by.data.get("name"))?;
        create_by
            .data
            .insert("name".to_string(), Value::String(name.clone()));
        assert_custom_channel_name_is_free(&ctx, &name, &[], &create_by.props).await?;
        if is_missing_str(create_by.data.get("secret")) {
            create_by.data.insert(
                "secret".to_string(),
                Value::String(generate_random_hex_secret()),
            );
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(raw_name) = update_by.data.get("name").cloned() {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let name = read_custom_channel_name(Some(&raw_name))?;
            update_by
                .data
                .insert("name".to_string(), Value::String(name.clone()));
            let except_ids: Vec<String> = rows
                .iter()
                .filter_map(|row| row.get("_id").and_then(Value::as_str).map(str::to_string))
                .collect();
            assert_custom_channel_name_is_free(&ctx, &name, &except_ids, &update_by.props).await?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::metadata::find_table;
    use serde_json::json;

    #[test]
    fn shipped_secret_values_are_rejected() {
        assert!(is_shipped_secret_value(""));
        assert!(is_shipped_secret_value("   "));
        assert!(is_shipped_secret_value("secret"));
        assert!(is_shipped_secret_value("SECRET"));
        assert!(is_shipped_secret_value(
            "please-change-this-to-random-value"
        ));
        assert!(!is_shipped_secret_value(
            "a1b2c3d4-e5f6-4789-abcd-ef0123456789"
        ));
    }

    #[test]
    fn monitor_step_limit_enforces_100_step_cap() {
        let ok_steps = json!({
            "value": { "monitorStepsInstanceArray": vec![json!({}); 100] }
        });
        assert!(assert_monitor_step_limit(Some(&ok_steps)).is_ok());
        let too_many = json!({
            "value": { "monitorStepsInstanceArray": vec![json!({}); 101] }
        });
        assert!(assert_monitor_step_limit(Some(&too_many)).is_err());
    }

    /// What `UserEmailChangeHooks` says to `props` setting their address to
    /// `email` (`{_type: "Email", value}` as the Dashboard sends it), on an
    /// install that bills its projects (OneUptime Cloud) or not. The service
    /// reaches no database (a pool that never connects): an answer that is
    /// not a database error was given before any row was read.
    async fn email_change(
        email: Option<&str>,
        props: InteractionProps,
        is_billing_enabled: bool,
    ) -> Result<Result<(), DbError>, Box<dyn std::error::Error>> {
        email_change_with_blocked_domains(email, props, is_billing_enabled, None).await
    }

    /// The same, on a server whose master admin blocked `blocked_domains`
    /// (as typed on Settings > Authentication).
    async fn email_change_with_blocked_domains(
        email: Option<&str>,
        props: InteractionProps,
        is_billing_enabled: bool,
        blocked_domains: Option<&str>,
    ) -> Result<Result<(), DbError>, Box<dyn std::error::Error>> {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(250))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        let config = ou_db_pg::PgServiceConfig {
            rbac: ou_db_pg::RbacEngine::new().with_billing_enabled(is_billing_enabled),
            ..ou_db_pg::PgServiceConfig::default()
        };
        let service =
            ou_db_pg::PgService::new(Arc::new(ou_db_pg::SqlxPgExecutor::new(pool, None)), config);
        let table = find_table("User").ok_or("no User table")?;
        let mut data = Map::new();
        data.insert("name".to_string(), json!("Ada"));
        if let Some(email) = email {
            data.insert(
                "email".to_string(),
                json!({ "_type": "Email", "value": email }),
            );
        }
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(PERSON));
        let update_by = UpdateBy::new(query, data, props);
        let ctx = HookContext {
            service: &service,
            table,
        };
        let hooks = UserEmailChangeHooks {
            cache: None,
            blocked_email_domains: BlockedEmailDomains::Listed(blocked_domains.map(str::to_string)),
        };
        Ok(hooks.on_before_update(ctx, update_by).await.map(|_| ()))
    }

    const PERSON: &str = "33333333-3333-4333-8333-333333333333";

    fn refused_as_disposable(answer: &Result<(), DbError>) -> bool {
        matches!(answer, Err(DbError::BadData(m)) if m == DISPOSABLE_EMAIL_SIGN_UP_MESSAGE)
    }

    #[tokio::test]
    async fn on_cloud_a_person_cannot_change_their_address_to_a_disposable_one(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let person = InteractionProps::for_user(PERSON, None::<String>);
        for email in [
            "someone@euploading.com",
            "Someone@Mail.GuerrillaMail.com",
            "  someone@sharklasers.com. ",
        ] {
            let answer = email_change(Some(email), person.clone(), true).await?;
            assert!(refused_as_disposable(&answer), "{email}: {answer:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn on_cloud_a_master_admin_cannot_give_an_account_a_disposable_address(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let admin = InteractionProps::master_admin(Some(PERSON));
        let answer = email_change(Some("someone@euploading.com"), admin.clone(), true).await?;
        assert!(refused_as_disposable(&answer), "{answer:?}");
        // An everyday address is set at once, as before.
        assert_eq!(
            email_change(Some("someone@gmail.com"), admin, true).await?,
            Ok(())
        );
        Ok(())
    }

    #[tokio::test]
    async fn oneuptimes_own_writes_are_not_asked() -> Result<(), Box<dyn std::error::Error>> {
        let answer = email_change(
            Some("someone@euploading.com"),
            InteractionProps::root(),
            true,
        )
        .await?;
        assert_eq!(answer, Ok(()));
        Ok(())
    }

    /// Nobody could sign in to an account again whose address is none.
    #[tokio::test]
    async fn an_account_is_never_left_without_an_address() -> Result<(), Box<dyn std::error::Error>>
    {
        for props in [
            InteractionProps::for_user(PERSON, None::<String>),
            InteractionProps::master_admin(Some(PERSON)),
            InteractionProps::root(),
        ] {
            for (email, refusal) in [
                ("", "Email  is not in valid format."),
                ("  ", "Email  is not in valid format."),
                ("Nope", "Email nope is not in valid format."),
                (
                    "ada@example.com, bo@example.com",
                    "Email ada@example.com, bo@example.com is not in valid format.",
                ),
            ] {
                assert_eq!(
                    email_change(Some(email), props.clone(), true).await?,
                    Err(DbError::BadData(refusal.to_string())),
                    "{email:?}"
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_update_that_leaves_the_address_alone_is_not_asked(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let person = InteractionProps::for_user(PERSON, None::<String>);
        assert_eq!(email_change(None, person, true).await?, Ok(()));
        Ok(())
    }

    #[tokio::test]
    async fn an_everyday_address_goes_on_to_be_held_until_it_is_confirmed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // The hook goes on to read the account, which this service's pool
        // cannot: the change was not refused for its domain.
        let person = InteractionProps::for_user(PERSON, None::<String>);
        let answer = email_change(Some("someone@gmail.com"), person, true).await?;
        assert!(!refused_as_disposable(&answer), "{answer:?}");
        assert!(answer.is_err(), "the hook read no account: {answer:?}");
        Ok(())
    }

    fn refused_as_blocked(answer: &Result<(), DbError>) -> bool {
        matches!(answer, Err(DbError::BadData(m)) if m == BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE)
    }

    #[tokio::test]
    async fn an_address_is_not_changed_to_one_at_a_blocked_domain_on_any_server(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let blocked = Some("blocked-mail.test\nschool.test");
        for is_billing_enabled in [true, false] {
            for props in [
                InteractionProps::for_user(PERSON, None::<String>),
                InteractionProps::master_admin(Some(PERSON)),
            ] {
                for email in ["someone@blocked-mail.test", " Someone@Mail.School.TEST "] {
                    let answer = email_change_with_blocked_domains(
                        Some(email),
                        props.clone(),
                        is_billing_enabled,
                        blocked,
                    )
                    .await?;
                    assert!(refused_as_blocked(&answer), "{email}: {answer:?}");
                }
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_disposable_address_is_refused_as_disposable_before_the_blocked_list(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let admin = InteractionProps::master_admin(Some(PERSON));
        let answer = email_change_with_blocked_domains(
            Some("someone@mailinator.com"),
            admin,
            true,
            Some("mailinator.com"),
        )
        .await?;
        assert!(refused_as_disposable(&answer), "{answer:?}");
        Ok(())
    }

    #[tokio::test]
    async fn the_blocked_list_leaves_other_addresses_and_oneuptimes_own_writes_alone(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let blocked = Some("blocked-mail.test");
        let admin = InteractionProps::master_admin(Some(PERSON));
        assert_eq!(
            email_change_with_blocked_domains(
                Some("someone@notblocked-mail.test"),
                admin,
                false,
                blocked,
            )
            .await?,
            Ok(())
        );
        assert_eq!(
            email_change_with_blocked_domains(
                Some("someone@blocked-mail.test"),
                InteractionProps::root(),
                false,
                blocked,
            )
            .await?,
            Ok(())
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_self_hosted_server_lets_an_account_have_any_address(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let admin = InteractionProps::master_admin(Some(PERSON));
        let answer = email_change(Some("someone@euploading.com"), admin, false).await?;
        assert_eq!(answer, Ok(()));
        let person = InteractionProps::for_user(PERSON, None::<String>);
        let answer = email_change(Some("someone@euploading.com"), person, false).await?;
        assert!(!refused_as_disposable(&answer), "{answer:?}");
        Ok(())
    }

    #[test]
    fn key_slug_metric_code_rename_and_validation_helpers_cover_edge_cases() {
        assert_eq!(
            extract_str(Some(&json!({ "value": "hi" }))).as_deref(),
            Some("hi")
        );
        assert_eq!(extract_str(Some(&json!(42))), None);
        assert!(is_missing_str(Some(&json!("   "))));

        assert_eq!(generate_random_hex_secret().len(), 64);

        assert!(is_shipped_secret_value(""));
        assert!(is_shipped_secret_value("secret"));
        assert!(is_shipped_secret_value("changeme"));
        assert!(is_shipped_secret_value("please-change-this-key"));
        assert!(!is_shipped_secret_value("prod-9f2c8b1a7e4d"));

        // Component key placeholder / blank refusal
        assert!(assert_created_component_key(Some(&json!("secret")), "a probe").is_err());
        assert!(assert_created_component_key(Some(&json!("   ")), "a probe").is_err());
        assert!(assert_created_component_key(
            Some(&json!("please-change-this-to-random-value")),
            "a runner",
        )
        .is_err());
        assert!(assert_created_component_key(
            Some(&json!("strong-random-key-1234567890abcdef")),
            "a probe",
        )
        .is_ok());
    }

    #[tokio::test]
    async fn probe_and_ai_agent_keys_cannot_be_chosen_or_overwritten_without_read_acl(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use crate::resource_defaults::ProbeHooks;
        use ou_db_pg::{
            find_table, InMemoryPgExecutor, PgService, PgServiceConfig, UserPermission,
            UserTenantAccessPermission,
        };

        let project_id = "11111111-1111-4111-8111-111111111111";
        let executor = Arc::new(InMemoryPgExecutor::new());
        let service = PgService::new(executor, PgServiceConfig::default());

        let member_props = |perm: &str| {
            let mut props = InteractionProps::for_user(PERSON, Some(project_id.to_string()));
            props.user_tenant_access_permission.insert(
                project_id.to_string(),
                UserTenantAccessPermission {
                    permissions: vec![UserPermission {
                        permission: perm.to_string(),
                        label_ids: Vec::new(),
                        is_block_permission: false,
                        scope: None,
                        team_id: None,
                        team_name: None,
                    }],
                    is_sso_sign_in_awaited: false,
                },
            );
            props
        };

        let admin_props = member_props("ProjectAdmin");
        let probe_member = member_props("ProjectMember");
        let ai_member = member_props("SettingsMember");

        // Probe: ProjectMember cannot choose key on create, and generated key is stripped on response.
        let probe_table = find_table("Probe").ok_or("Probe table")?;
        let probe_hooks = ProbeHooks::default();
        let probe_ctx = HookContext {
            service: &service,
            table: probe_table,
        };

        let chosen_probe = CreateBy::new(
            json!({ "projectId": project_id, "name": "p1", "key": "attacker-chosen-probe-key-1234" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            probe_member.clone(),
        );
        assert!(matches!(
            probe_hooks.on_before_create(probe_ctx, chosen_probe).await,
            Err(DbError::BadData(_))
        ));

        let auto_probe = CreateBy::new(
            json!({ "projectId": project_id, "name": "p1" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            probe_member.clone(),
        );
        let mut on_create = probe_hooks.on_before_create(probe_ctx, auto_probe).await?;
        assert!(on_create.create_by.data.get("key").is_some());
        let created_row = on_create.create_by.data.clone();
        let returned_to_member = probe_hooks
            .on_create_success(probe_ctx, &mut on_create, created_row.clone())
            .await?;
        assert!(
            !returned_to_member.contains_key("key"),
            "non-key-reader must not receive generated Probe.key on create"
        );

        // ProjectAdmin CAN supply and receive Probe.key on create.
        let admin_probe = CreateBy::new(
            json!({ "projectId": project_id, "name": "p2", "key": "admin-chosen-probe-key-123456" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            admin_props.clone(),
        );
        let mut on_admin_create = probe_hooks.on_before_create(probe_ctx, admin_probe).await?;
        let admin_created_row = on_admin_create.create_by.data.clone();
        let returned_to_admin = probe_hooks
            .on_create_success(probe_ctx, &mut on_admin_create, admin_created_row)
            .await?;
        assert_eq!(
            returned_to_admin.get("key"),
            Some(&json!("admin-chosen-probe-key-123456"))
        );

        // Schema ACL must restrict Probe.key and AIAgent.key updates to ProjectOwner / ProjectAdmin only.
        let probe_key_col = probe_table.find_column("key").ok_or("Probe.key")?;
        assert_eq!(
            probe_key_col.update_permissions(),
            &["ProjectOwner", "ProjectAdmin"]
        );

        // AIAgent: SettingsMember cannot choose key on create, and generated key is stripped on response.
        let ai_table = find_table("AIAgent").ok_or("AIAgent table")?;
        let ai_key_col = ai_table.find_column("key").ok_or("AIAgent.key")?;
        assert_eq!(
            ai_key_col.update_permissions(),
            &["ProjectOwner", "ProjectAdmin"]
        );
        let ai_hooks = AIAgentHooks;
        let ai_ctx = HookContext {
            service: &service,
            table: ai_table,
        };

        let chosen_ai = CreateBy::new(
            json!({ "projectId": project_id, "name": "a1", "key": "attacker-chosen-ai-key-123456" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            ai_member.clone(),
        );
        assert!(matches!(
            ai_hooks.on_before_create(ai_ctx, chosen_ai).await,
            Err(DbError::BadData(_))
        ));

        let auto_ai = CreateBy::new(
            json!({ "projectId": project_id, "name": "a1" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            ai_member,
        );
        let mut on_ai_create = ai_hooks.on_before_create(ai_ctx, auto_ai).await?;
        assert!(on_ai_create.create_by.data.get("key").is_some());
        let ai_created_row = on_ai_create.create_by.data.clone();
        let returned_ai = ai_hooks
            .on_create_success(ai_ctx, &mut on_ai_create, ai_created_row)
            .await?;
        assert!(
            !returned_ai.contains_key("key"),
            "non-key-reader must not receive generated AIAgent.key on create"
        );
        Ok(())
    }
}
