//! Create defaults, custom field option rename propagation, and create/update
//! validation hooks (`#14404` & `#14405`).
//!
//! All hooks in this module are registered via [`PgHookRegistry::register_additional`]
//! so they layer cleanly alongside table-specific hooks owned by other crates.

use crate::cache_generations::{bump_cache_generations, DEFAULT_GENERATION_TTL};
use crate::deps::HookCache;
use crate::js;
use crate::project_default_row::ProjectDefaultRow;
use crate::ModelHookDeps;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    quote_table_ident, relation_id, CarryForward, CreateBy, DbError, HookContext,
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
use std::collections::{HashMap, HashSet};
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
mod user_notification_rule;
mod validations_and_guards;

use auto_remediation_rule::AutoRemediationRuleHooks;
use calendar_feed::ScheduledMaintenanceCalendarFeedHooks;
pub use calendar_feed::SCHEDULED_MAINTENANCE_CALENDAR_FEED_EXISTS_MESSAGE;
use custom_field_mapping::{
    backfill_mapped_custom_field_values, validate_custom_field_mapping_on_create,
    validate_custom_field_mapping_on_update, CustomFieldMappingTargetHooks,
    MonitorCustomFieldPropagationHooks, MAPPING_TARGETS,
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
use user_notification_rule::UserNotificationRuleHooks;
#[cfg(test)]
use validations_and_guards::{validate_totp_secret_value, BlockedEmailDomains};
use validations_and_guards::{
    CodeRepositoryHooks, MonitorSecretTotpHooks, MonitorStepLimitHooks, MonitorTestHooks,
    ReminderIntervalValidationHooks, TeamBuiltInProtectionHooks, TeamOwnerBuiltInGuardHooks,
    UserEmailChangeHooks, UserNotificationSettingHooks,
};

/// `miscDataProps` key carrying renamed dropdown custom-field options (`CustomFieldOptionEdit.ts`).
pub const RENAMED_DROPDOWN_OPTIONS_KEY: &str = "renamedDropdownOptions";

/// Maximum dropdown option renames allowed in a single update (`MAX_DROPDOWN_OPTION_RENAMES`).
pub const MAX_DROPDOWN_OPTION_RENAMES: usize = 500;

/// Maximum steps allowed on a `Monitor` or `MonitorTest` (`MAX_MONITOR_STEPS`).
pub const MAX_MONITOR_STEPS: usize = 100;

/// Maximum `MonitorTest` runs per project in [`MONITOR_TEST_WINDOW_IN_MINUTES`].
pub const MAX_MONITOR_TESTS_PER_PROJECT_IN_WINDOW: i64 = 30;

/// Rolling window in minutes for `MonitorTest` rate limiting.
pub const MONITOR_TEST_WINDOW_IN_MINUTES: i64 = 10;

/// Reminder interval bounds in minutes: 1 minute to 1 year.
pub const MIN_REMINDER_INTERVAL_MINUTES: i64 = 1;
pub const MAX_REMINDER_INTERVAL_MINUTES: i64 = 365 * 24 * 60;

/// All custom field definition tables paired with the target table whose
/// `customFields` JSON column stores their values (`#14405` Finding 3).
pub const CUSTOM_FIELD_TARGET_TABLES: &[(&str, &str)] = &[
    ("IncidentCustomField", "Incident"),
    ("AlertCustomField", "Alert"),
    ("MonitorCustomField", "Monitor"),
    ("ScheduledMaintenanceCustomField", "ScheduledMaintenance"),
    ("StatusPageCustomField", "StatusPage"),
    ("SecurityCaseCustomField", "SecurityCase"),
    ("InventoryItemCustomField", "InventoryItem"),
    ("ServiceCustomField", "Service"),
    ("OnCallDutyPolicyCustomField", "OnCallDutyPolicy"),
    ("TeamCustomField", "Team"),
    ("TeamMemberCustomField", "TeamMember"),
];

/// Notification contact tables requiring a `verificationCode` on create.
pub const VERIFICATION_CODE_TABLES: &[&str] = &[
    "UserEmail",
    "UserSMS",
    "UserCall",
    "UserWhatsApp",
    "UserTelegram",
    "UserIncomingCallNumber",
];

/// Measurement tables paired with their `metricName` prefix (`#14404` Finding 2).
pub const MEASUREMENT_TABLES: &[(&str, &str)] = &[
    ("IncidentMeasurement", "oneuptime.incident.measurement."),
    ("AlertMeasurement", "oneuptime.alert.measurement."),
    (
        "ScheduledMaintenanceMeasurement",
        "oneuptime.scheduled-maintenance.measurement.",
    ),
];

/// Recording rule tables needing `outputMetricName` defaulted when omitted.
pub const RECORDING_RULE_TABLES: &[&str] = &[
    "MetricRecordingRule",
    "LogRecordingRule",
    "TraceRecordingRule",
];

/// Reminder rule tables needing `reminderIntervalInMinutes` validation.
pub const REMINDER_RULE_TABLES: &[&str] = &[
    "IncidentReminderRule",
    "AlertReminderRule",
    "ScheduledMaintenanceReminderRule",
];

/// Tables registered by [`register_wave4_hooks`].
pub const WAVE4_HOOK_TABLES: &[&str] = &[
    "IoTDeviceCredential",
    "NetworkDeviceRole",
    "RumSessionErasureRequest",
    "MessageQueue",
    "DatabaseServer",
    "InventoryItem",
    "IncomingRequestSecret",
    "AIAgent",
    "Probe",
    "Runner",
    "IncidentMeasurement",
    "AlertMeasurement",
    "ScheduledMaintenanceMeasurement",
    "ScheduledMaintenanceCalendarFeed",
    "Holiday",
    "UserEmail",
    "UserSMS",
    "UserCall",
    "UserWhatsApp",
    "UserTelegram",
    "UserIncomingCallNumber",
    "CustomNotificationChannel",
    "MetricRecordingRule",
    "LogRecordingRule",
    "TraceRecordingRule",
    "IncidentCustomField",
    "AlertCustomField",
    "MonitorCustomField",
    "ScheduledMaintenanceCustomField",
    "Alert",
    "Incident",
    "ScheduledMaintenance",
    "StatusPageCustomField",
    "SecurityCaseCustomField",
    "InventoryItemCustomField",
    "ServiceCustomField",
    "OnCallDutyPolicyCustomField",
    "TeamCustomField",
    "TeamMemberCustomField",
    "Monitor",
    "MonitorTest",
    "MonitorSecret",
    "UserNotificationRule",
    "UserNotificationSetting",
    "IncidentOnCallRule",
    "AlertOnCallRule",
    "IncidentEpisodeOnCallRule",
    "AlertEpisodeOnCallRule",
    "IncidentReminderRule",
    "AlertReminderRule",
    "ScheduledMaintenanceReminderRule",
    "AutoRemediationRule",
    "CodeRepository",
    "Team",
    "TeamOwnerUser",
    "TeamOwnerTeam",
    "User",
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
    registry.register_additional(
        "RumSessionErasureRequest",
        Arc::new(RumSessionErasureRequestHooks),
    )?;
    registry.register_additional("MessageQueue", Arc::new(MessageQueueHooks))?;
    registry.register_additional("DatabaseServer", Arc::new(DatabaseServerHooks))?;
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
    registry.register_additional("Holiday", Arc::new(HolidayHooks))?;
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

    for &(field_table, target_table) in CUSTOM_FIELD_TARGET_TABLES {
        registry.register_additional(
            field_table,
            Arc::new(CustomFieldOptionRenameHooks {
                target_table,
                postgres: deps.postgres.clone(),
            }),
        )?;
    }

    registry.register_additional("Monitor", Arc::new(MonitorStepLimitHooks))?;
    registry.register_additional(
        "Monitor",
        Arc::new(MonitorCustomFieldPropagationHooks {
            postgres: deps.postgres.clone(),
        }),
    )?;
    for &target in MAPPING_TARGETS {
        registry.register_additional(
            target.target_table,
            Arc::new(CustomFieldMappingTargetHooks {
                target,
                postgres: deps.postgres.clone(),
            }),
        )?;
    }
    registry.register_additional(
        "MonitorTest",
        Arc::new(MonitorTestHooks {
            postgres: deps.postgres.clone(),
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
    for &table in REMINDER_RULE_TABLES {
        registry.register_additional(table, Arc::new(ReminderIntervalValidationHooks))?;
    }
    registry.register_additional("AutoRemediationRule", Arc::new(AutoRemediationRuleHooks))?;
    registry.register_additional("CodeRepository", Arc::new(CodeRepositoryHooks))?;
    registry.register_additional(
        "Team",
        Arc::new(TeamBuiltInProtectionHooks {
            enterprise_features: deps.enterprise_features.clone(),
        }),
    )?;
    registry.register_additional("TeamOwnerUser", Arc::new(TeamOwnerBuiltInGuardHooks))?;
    registry.register_additional("TeamOwnerTeam", Arc::new(TeamOwnerBuiltInGuardHooks))?;
    registry.register_additional("User", Arc::new(UserEmailChangeHooks::default()))?;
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

fn generate_random_hex_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill(&mut bytes);
    hex::encode(bytes)
}

fn snake_case_metric_name(raw: &str, max_len: usize) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        format!("metric_{}", &Uuid::new_v4().simple().to_string()[..8])
    } else {
        trimmed.chars().take(max_len).collect()
    }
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

#[derive(Debug, Default)]
struct RumSessionErasureRequestHooks;

#[async_trait]
impl ModelHooks for RumSessionErasureRequestHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if create_by.data.get("requestedAt").is_none_or(Value::is_null) {
            create_by.data.insert(
                "requestedAt".to_string(),
                Value::String(Utc::now().to_rfc3339()),
            );
        }
        Ok(OnCreate::new(create_by))
    }
}

#[derive(Debug, Default)]
struct MessageQueueHooks;

#[async_trait]
impl ModelHooks for MessageQueueHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let system = extract_str(create_by.data.get("messagingSystem"))
            .unwrap_or_else(|| "custom".to_string());
        let destination = extract_str(create_by.data.get("destinationName")).unwrap_or_default();
        if is_missing_str(create_by.data.get("queueIdentifier")) {
            let identifier = if !destination.trim().is_empty() {
                format!("{}:{}", system.trim(), destination.trim())
            } else {
                format!("{}:{}", system.trim(), Uuid::new_v4())
            };
            create_by.data.insert(
                "queueIdentifier".to_string(),
                Value::String(identifier.chars().take(500).collect()),
            );
        }
        if is_missing_str(create_by.data.get("name")) {
            let fallback = if !destination.trim().is_empty() {
                destination.trim().to_string()
            } else {
                extract_str(create_by.data.get("queueIdentifier")).unwrap_or_default()
            };
            create_by.data.insert(
                "name".to_string(),
                Value::String(fallback.chars().take(100).collect()),
            );
        }
        Ok(OnCreate::new(create_by))
    }
}

#[derive(Debug, Default)]
struct DatabaseServerHooks;

#[async_trait]
impl ModelHooks for DatabaseServerHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let db_system =
            extract_str(create_by.data.get("dbSystem")).unwrap_or_else(|| "custom".to_string());
        let host = extract_str(create_by.data.get("host"))
            .or_else(|| extract_str(create_by.data.get("databaseName")))
            .unwrap_or_default();
        let existing_name = extract_str(create_by.data.get("name")).unwrap_or_default();
        if is_missing_str(create_by.data.get("databaseIdentifier")) {
            let suffix = if !host.trim().is_empty() {
                host.trim().to_string()
            } else if !existing_name.trim().is_empty() {
                existing_name.trim().to_string()
            } else {
                Uuid::new_v4().to_string()
            };
            let identifier = format!("{}:{}", db_system.trim(), suffix);
            create_by.data.insert(
                "databaseIdentifier".to_string(),
                Value::String(identifier.chars().take(500).collect()),
            );
        }
        if is_missing_str(create_by.data.get("name")) {
            let fallback = if !host.trim().is_empty() {
                host.trim().to_string()
            } else {
                extract_str(create_by.data.get("databaseIdentifier")).unwrap_or_default()
            };
            create_by.data.insert(
                "name".to_string(),
                Value::String(fallback.chars().take(100).collect()),
            );
        }
        Ok(OnCreate::new(create_by))
    }
}

/// A project has one default AI agent: the one it runs on unless told otherwise.
const AI_AGENT_DEFAULT: ProjectDefaultRow = ProjectDefaultRow::new("isDefault");

#[derive(Debug, Default)]
struct AIAgentHooks;

#[async_trait]
impl ModelHooks for AIAgentHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.data.contains_key("key")
            || create_by.data.get("key").is_some_and(Value::is_null)
        {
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
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        AI_AGENT_DEFAULT.after_create(&ctx, &created).await?;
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

#[derive(Debug, Default)]
struct HolidayHooks;

#[async_trait]
impl ModelHooks for HolidayHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let starts_on = extract_str(create_by.data.get("startsOn")).unwrap_or_default();
        if is_missing_str(create_by.data.get("endsOn")) && !starts_on.trim().is_empty() {
            create_by.data.insert(
                "endsOn".to_string(),
                Value::String(starts_on.trim().to_string()),
            );
        }
        let ends_on = extract_str(create_by.data.get("endsOn")).unwrap_or_default();
        if !starts_on.trim().is_empty()
            && !ends_on.trim().is_empty()
            && ends_on.trim() < starts_on.trim()
        {
            return Err(DbError::BadData(
                "Holiday end date cannot be before its start date.".to_string(),
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let starts_on = extract_str(update_by.data.get("startsOn"));
        let ends_on = extract_str(update_by.data.get("endsOn"));
        if let (Some(s), Some(e)) = (starts_on, ends_on) {
            if !s.trim().is_empty() && !e.trim().is_empty() && e.trim() < s.trim() {
                return Err(DbError::BadData(
                    "Holiday end date cannot be before its start date.".to_string(),
                ));
            }
        }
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

#[derive(Debug, Default)]
struct RecordingRuleHooks;

#[async_trait]
impl ModelHooks for RecordingRuleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_missing_str(create_by.data.get("outputMetricName")) {
            let name = extract_str(create_by.data.get("name")).unwrap_or_default();
            let project_id = create_by
                .data
                .get("projectId")
                .and_then(relation_id::read)
                .or_else(|| create_by.props.normalized_tenant_id());
            let taken = recording_rule_output_names(ctx, project_id).await?;
            create_by.data.insert(
                "outputMetricName".to_string(),
                Value::String(unused_output_metric_name(&name, &taken)),
            );
        }
        Ok(OnCreate::new(create_by))
    }
}

/// `RECORDING_RULE_OUTPUT_METRIC_NAME_MAX_LENGTH`.
const RECORDING_RULE_OUTPUT_NAME_LENGTH: usize = 64;

/// The metric a rule named `rule_name` writes when it names none (`generateOutputMetricName`):
/// its name's, or the first of `name_2`, `name_3`... no other rule of the project writes. Two
/// rules writing one metric would mix their data.
fn unused_output_metric_name(rule_name: &str, taken: &HashSet<String>) -> String {
    let made = snake_case_metric_name(rule_name, RECORDING_RULE_OUTPUT_NAME_LENGTH);
    if !taken.contains(&made) {
        return made;
    }
    let mut number = 2usize;
    loop {
        let suffix = format!("_{number}");
        let start: String = made
            .chars()
            .take(RECORDING_RULE_OUTPUT_NAME_LENGTH - suffix.len())
            .collect();
        let candidate = format!("{}{suffix}", start.trim_end_matches('_'));
        if !taken.contains(&candidate) {
            return candidate;
        }
        number += 1;
    }
}

/// Every metric the project's metric, log and trace recording rules write
/// (`getOutputMetricNamesInProject`), read as OneUptime: a made name must not be one of a rule its
/// creator may not see.
async fn recording_rule_output_names(
    ctx: HookContext<'_>,
    project_id: Option<String>,
) -> Result<HashSet<String>, DbError> {
    let mut names = HashSet::new();
    let Some(project_id) = project_id else {
        return Ok(names);
    };
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let select = Map::from_iter([("outputMetricName".to_string(), Value::Bool(true))]);
    for table in RECORDING_RULE_TABLES.iter().copied().filter_map(find_table) {
        let query = Map::from_iter([("projectId".to_string(), Value::String(project_id.clone()))]);
        let found = ctx
            .service
            .find_by(table, query, Some(&select), None, 0, 10_000, &root, false)
            .await?;
        names.extend(
            found
                .rows
                .iter()
                .filter_map(|row| extract_str(row.get("outputMetricName"))),
        );
    }
    Ok(names)
}

// ============================================================================
// Part B: Generic Custom Field Option Rename Hooks (#14405 Finding 3)
// ============================================================================

#[derive(Debug, Clone)]
struct CustomFieldRenameCarry {
    fields: Vec<(String, String)>, // (project_id, field_name)
    renames: HashMap<String, String>,
}

#[derive(Debug, Clone)]
struct CustomFieldOptionRenameHooks {
    target_table: &'static str,
    postgres: Option<PgPool>,
}

fn parse_renamed_dropdown_options(
    misc: &Map<String, Value>,
) -> Result<Option<HashMap<String, String>>, DbError> {
    let Some(raw) = misc.get(RENAMED_DROPDOWN_OPTIONS_KEY) else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(arr) = raw.as_array() else {
        return Err(DbError::BadData(format!(
            "{RENAMED_DROPDOWN_OPTIONS_KEY} must be a list of {{ \"from\", \"to\" }} pairs."
        )));
    };
    if arr.len() > MAX_DROPDOWN_OPTION_RENAMES {
        return Err(DbError::BadData(format!(
            "At most {MAX_DROPDOWN_OPTION_RENAMES} dropdown option renames may be applied in one update."
        )));
    }
    let mut map = HashMap::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            return Err(DbError::BadData(format!(
                "Each entry of {RENAMED_DROPDOWN_OPTIONS_KEY} must be {{ \"from\": <the value records hold>, \"to\": <the option it becomes> }}, both text."
            )));
        };
        let (Some(from), Some(to)) = (
            obj.get("from").and_then(Value::as_str).map(str::trim),
            obj.get("to").and_then(Value::as_str).map(str::trim),
        ) else {
            return Err(DbError::BadData(format!(
                "Each entry of {RENAMED_DROPDOWN_OPTIONS_KEY} must be {{ \"from\": <the value records hold>, \"to\": <the option it becomes> }}, both text."
            )));
        };
        if !from.is_empty() && !to.is_empty() && from != to {
            map.insert(from.to_string(), to.to_string());
        }
    }
    Ok((!map.is_empty()).then_some(map))
}

fn rewrite_custom_field_value(val: &Value, renames: &HashMap<String, String>) -> Option<Value> {
    match val {
        Value::String(s) => renames.get(s.as_str()).map(|to| Value::String(to.clone())),
        Value::Array(items) => {
            let mut changed = false;
            let mut seen = HashSet::new();
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                if let Some(s) = item.as_str() {
                    let mapped = match renames.get(s) {
                        Some(to) => {
                            changed = true;
                            to.as_str()
                        }
                        None => s,
                    };
                    if seen.insert(mapped.to_string()) {
                        out.push(Value::String(mapped.to_string()));
                    }
                } else {
                    out.push(item.clone());
                }
            }
            changed.then_some(Value::Array(out))
        }
        _ => None,
    }
}

#[async_trait]
impl ModelHooks for CustomFieldOptionRenameHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_custom_field_mapping_on_create(ctx, &mut create_by).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = created.get("projectId").and_then(relation_id::read);
        backfill_mapped_custom_field_values(ctx, self.postgres.as_ref(), project_id.as_deref())
            .await;
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_custom_field_mapping_on_update(ctx, &mut update_by).await?;

        let Some(renames) = parse_renamed_dropdown_options(&update_by.misc_data_props)? else {
            return Ok(OnUpdate::new(update_by));
        };
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let new_name = extract_str(update_by.data.get("name"));
        let fields: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|row| {
                let pid = row.get("projectId").and_then(relation_id::read)?;
                let name = new_name.clone().or_else(|| extract_str(row.get("name")))?;
                (!name.trim().is_empty()).then_some((pid, name))
            })
            .collect();
        if fields.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(CustomFieldRenameCarry { fields, renames }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(carry) = on_update.carry_forward.take::<CustomFieldRenameCarry>() {
            self.apply_dropdown_renames(ctx, &carry).await?;
        }

        if !updated_ids.is_empty() {
            let mut project_id = on_update.update_by.props.normalized_tenant_id();
            if project_id.is_none() {
                let mut root = InteractionProps::root();
                root.ignore_hooks = true;
                let mut select = Map::new();
                select.insert("projectId".to_string(), Value::Bool(true));
                if let Some(row) = ctx
                    .service
                    .find_one_by_id(ctx.table, updated_ids[0], Some(&select), &root)
                    .await?
                {
                    project_id = row.get("projectId").and_then(relation_id::read);
                }
            }
            backfill_mapped_custom_field_values(ctx, self.postgres.as_ref(), project_id.as_deref())
                .await;
        }
        Ok(())
    }
}

impl CustomFieldOptionRenameHooks {
    async fn apply_dropdown_renames(
        &self,
        ctx: HookContext<'_>,
        carry: &CustomFieldRenameCarry,
    ) -> Result<(), DbError> {
        let Some(target_desc) = find_table(self.target_table) else {
            return Ok(());
        };
        if let Some(pool) = self.postgres.as_ref() {
            let tbl = quote_table_ident(target_desc.table_name)?;
            for (pid_str, field_name) in &carry.fields {
                let Ok(pid) = Uuid::parse_str(pid_str) else {
                    continue;
                };
                let select_sql = format!(
                    r#"SELECT "_id", "customFields" FROM {tbl}
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL
                         AND "customFields" IS NOT NULL
                         AND "customFields" ? $2"#
                );
                let rows: Vec<(Uuid, Value)> = sqlx::query_as(sqlx::AssertSqlSafe(select_sql))
                    .bind(pid)
                    .bind(field_name)
                    .fetch_all(pool)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?;
                for (row_id, mut cf) in rows {
                    if let Some(obj) = cf.as_object_mut() {
                        if let Some(existing) = obj.get(field_name) {
                            if let Some(rewritten) =
                                rewrite_custom_field_value(existing, &carry.renames)
                            {
                                obj.insert(field_name.clone(), rewritten);
                                let update_sql = format!(
                                    r#"UPDATE {tbl} SET "customFields" = $1, "updatedAt" = now()
                                       WHERE "_id" = $2 AND "deletedAt" IS NULL"#
                                );
                                sqlx::query(sqlx::AssertSqlSafe(update_sql))
                                    .bind(&cf)
                                    .bind(row_id)
                                    .execute(pool)
                                    .await
                                    .map_err(|e| DbError::Database(e.to_string()))?;
                            }
                        }
                    }
                }
            }
            return Ok(());
        }

        // In-memory fallback using PgService
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        for (pid_str, field_name) in &carry.fields {
            let mut q = Map::new();
            q.insert("projectId".to_string(), Value::String(pid_str.clone()));
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert("customFields".to_string(), Value::Bool(true));
            let found = ctx
                .service
                .find_by(target_desc, q, Some(&sel), None, 0, 10_000, &root, false)
                .await?;
            for row in found.rows {
                let Some(row_id) = row.get("_id").and_then(relation_id::read) else {
                    continue;
                };
                let Some(mut cf) = row.get("customFields").cloned() else {
                    continue;
                };
                if let Some(obj) = cf.as_object_mut() {
                    if let Some(existing) = obj.get(field_name) {
                        if let Some(rewritten) =
                            rewrite_custom_field_value(existing, &carry.renames)
                        {
                            obj.insert(field_name.clone(), rewritten);
                            let mut uq = Map::new();
                            uq.insert("_id".to_string(), Value::String(row_id));
                            let mut patch = Map::new();
                            patch.insert("customFields".to_string(), cf);
                            ctx.service
                                .update_by(target_desc, UpdateBy::new(uq, patch, root.clone()))
                                .await?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn totp_secret_validator_accepts_base32_and_otpauth_only() {
        assert!(validate_totp_secret_value(Some(&json!("JBSWY3DPEHPK3PXP"))).is_ok());
        assert!(validate_totp_secret_value(Some(&json!(
            "otpauth://totp/OneUptime:test@example.com?secret=JBSWY3DPEHPK3PXP&issuer=OneUptime"
        )))
        .is_ok());
        assert!(validate_totp_secret_value(Some(&json!("not-valid-base32!@#"))).is_err());
        assert!(validate_totp_secret_value(Some(&json!(
            "otpauth://hotp/Test?secret=JBSWY3DPEHPK3PXP"
        )))
        .is_err());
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
    fn custom_field_option_rewrite_handles_single_and_multiselect() {
        let mut renames = HashMap::new();
        renames.insert("Old".to_string(), "New".to_string());
        assert_eq!(
            rewrite_custom_field_value(&json!("Old"), &renames),
            Some(json!("New"))
        );
        assert_eq!(rewrite_custom_field_value(&json!("Keep"), &renames), None);
        assert_eq!(
            rewrite_custom_field_value(&json!(["Old", "Keep", "New"]), &renames),
            Some(json!(["New", "Keep"]))
        );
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

        assert_eq!(snake_case_metric_name("CPU Usage %", 40), "cpu_usage");
        assert!(snake_case_metric_name("!!!", 40).starts_with("metric_"));

        assert!(is_shipped_secret_value(""));
        assert!(is_shipped_secret_value("secret"));
        assert!(is_shipped_secret_value("changeme"));
        assert!(is_shipped_secret_value("please-change-this-key"));
        assert!(!is_shipped_secret_value("prod-9f2c8b1a7e4d"));

        let mut taken = HashSet::new();
        assert_eq!(
            unused_output_metric_name("Errors Rate", &taken),
            "errors_rate"
        );
        taken.insert("errors_rate".to_string());
        assert_eq!(
            unused_output_metric_name("Errors Rate", &taken),
            "errors_rate_2"
        );
        taken.insert("errors_rate_2".to_string());
        assert_eq!(
            unused_output_metric_name("Errors Rate", &taken),
            "errors_rate_3"
        );

        // parse_renamed_dropdown_options
        assert_eq!(parse_renamed_dropdown_options(&Map::new()).ok(), Some(None));
        let null_map = Map::from_iter([(RENAMED_DROPDOWN_OPTIONS_KEY.to_string(), Value::Null)]);
        assert_eq!(parse_renamed_dropdown_options(&null_map).ok(), Some(None));
        let bad_type = Map::from_iter([(RENAMED_DROPDOWN_OPTIONS_KEY.to_string(), json!("bad"))]);
        assert!(parse_renamed_dropdown_options(&bad_type).is_err());
        let too_many: Vec<Value> = (0..=MAX_DROPDOWN_OPTION_RENAMES)
            .map(|i| json!({ "from": format!("a{i}"), "to": format!("b{i}") }))
            .collect();
        let big_map = Map::from_iter([(
            RENAMED_DROPDOWN_OPTIONS_KEY.to_string(),
            Value::Array(too_many),
        )]);
        assert!(parse_renamed_dropdown_options(&big_map).is_err());
        let bad_entry =
            Map::from_iter([(RENAMED_DROPDOWN_OPTIONS_KEY.to_string(), json!(["not-obj"]))]);
        assert!(parse_renamed_dropdown_options(&bad_entry).is_err());
        let bad_fields = Map::from_iter([(
            RENAMED_DROPDOWN_OPTIONS_KEY.to_string(),
            json!([{ "from": 1 }]),
        )]);
        assert!(parse_renamed_dropdown_options(&bad_fields).is_err());
        let ok_map = Map::from_iter([(
            RENAMED_DROPDOWN_OPTIONS_KEY.to_string(),
            json!([{ "from": "A", "to": "B" }, { "from": "Same", "to": "Same" }]),
        )]);
        let parsed = parse_renamed_dropdown_options(&ok_map).ok().flatten();
        assert_eq!(
            parsed.and_then(|m| m.get("A").cloned()).as_deref(),
            Some("B")
        );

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
}
