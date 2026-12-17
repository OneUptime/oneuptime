//! Create defaults, custom field option rename propagation, and create/update
//! validation hooks (`#14404` & `#14405`).
//!
//! All hooks in this module are registered via [`PgHookRegistry::register_additional`]
//! so they layer cleanly alongside table-specific hooks owned by other crates.

use crate::project_default_row::ProjectDefaultRow;
use crate::ModelHookDeps;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    quote_table_ident, relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry,
    PgRow, UpdateBy,
};
use ou_security::disposable_email::{self, DISPOSABLE_EMAIL_SIGN_UP_MESSAGE};
use ou_security::email_domain_blocklist::{self, BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE};
use rand::Rng;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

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

/// Maximum accepted-risk duration on `DataSecurityIssue` in days (`MAX_ACCEPTANCE_IN_DAYS`).
pub const MAX_ACCEPTANCE_IN_DAYS: i64 = 365;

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

/// Notification contact tables requiring a generated 6-digit `verificationCode` on create.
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
    "DataStore",
    "IncidentCustomField",
    "AlertCustomField",
    "MonitorCustomField",
    "ScheduledMaintenanceCustomField",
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
    "IncidentReminderRule",
    "AlertReminderRule",
    "ScheduledMaintenanceReminderRule",
    "SecurityEventDestination",
    "ThreatIntelFeed",
    "SecurityWatchlist",
    "SecurityWatchlistItem",
    "DataSecurityIssue",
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
    registry.register_additional("IoTDeviceCredential", Arc::new(IoTDeviceCredentialHooks))?;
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
        Arc::new(IncomingRequestSecretHooks),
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
    for &(table, prefix) in MEASUREMENT_TABLES {
        registry.register_additional(table, Arc::new(MeasurementHooks { prefix }))?;
    }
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
    registry.register_additional("DataStore", Arc::new(DataStoreKeyDefaultHooks))?;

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
        "MonitorTest",
        Arc::new(MonitorTestLimitHooks {
            postgres: deps.postgres.clone(),
        }),
    )?;
    registry.register_additional("MonitorSecret", Arc::new(MonitorSecretTotpHooks))?;
    registry.register_additional("UserNotificationRule", Arc::new(UserNotificationRuleHooks))?;
    registry.register_additional(
        "UserNotificationSetting",
        Arc::new(UserNotificationSettingHooks),
    )?;
    registry.register_additional("IncidentOnCallRule", Arc::new(OnCallRuleHooks))?;
    registry.register_additional("AlertOnCallRule", Arc::new(OnCallRuleHooks))?;
    for &table in REMINDER_RULE_TABLES {
        registry.register_additional(table, Arc::new(ReminderIntervalValidationHooks))?;
    }
    registry.register_additional(
        "SecurityEventDestination",
        Arc::new(SecurityEventDestinationHooks),
    )?;
    registry.register_additional("ThreatIntelFeed", Arc::new(ThreatIntelFeedHooks))?;
    registry.register_additional(
        "SecurityWatchlist",
        Arc::new(SecurityWatchlistDeleteGuardHooks {
            postgres: deps.postgres.clone(),
        }),
    )?;
    registry.register_additional(
        "SecurityWatchlistItem",
        Arc::new(SecurityWatchlistItemHooks {
            postgres: deps.postgres.clone(),
        }),
    )?;
    registry.register_additional("DataSecurityIssue", Arc::new(DataSecurityIssueHooks))?;
    registry.register_additional("AutoRemediationRule", Arc::new(AutoRemediationRuleHooks))?;
    registry.register_additional("CodeRepository", Arc::new(CodeRepositoryHooks))?;
    registry.register_additional("Team", Arc::new(TeamBuiltInProtectionHooks))?;
    registry.register_additional("TeamOwnerUser", Arc::new(TeamOwnerBuiltInGuardHooks))?;
    registry.register_additional("TeamOwnerTeam", Arc::new(TeamOwnerBuiltInGuardHooks))?;
    registry.register_additional("User", Arc::new(UserEmailChangeHooks::default()))?;
    Ok(())
}

// ============================================================================
// Shared helpers
// ============================================================================

fn extract_str(val: Option<&Value>) -> Option<String> {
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

fn is_missing_str(val: Option<&Value>) -> bool {
    extract_str(val).is_none_or(|s| s.trim().is_empty())
}

fn generate_random_hex_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill(&mut bytes);
    hex::encode(bytes)
}

fn generate_six_digit_code() -> String {
    let n: u32 = rand::thread_rng().gen_range(100_000..=999_999);
    n.to_string()
}

fn slugify_key(raw: &str, max_len: usize) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('-');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        let fallback = Uuid::new_v4().simple().to_string();
        fallback.chars().take(max_len).collect()
    } else {
        trimmed.chars().take(max_len).collect()
    }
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

fn assert_monitor_step_limit(monitor_steps: Option<&Value>) -> Result<(), DbError> {
    let count = count_monitor_steps(monitor_steps);
    if count > MAX_MONITOR_STEPS {
        return Err(DbError::BadData(format!(
            "A monitor can have at most {MAX_MONITOR_STEPS} steps, and this one has {count}. Split the checks across more monitors."
        )));
    }
    Ok(())
}

fn project_id_of(data: &PgRow, props: &InteractionProps) -> Option<String> {
    data.get("projectId")
        .and_then(relation_id::read)
        .or_else(|| data.get("project").and_then(relation_id::read))
        .or_else(|| props.normalized_tenant_id())
}

// ============================================================================
// Part A: Missing NOT NULL create defaults (#14404)
// ============================================================================

#[derive(Debug, Default)]
struct IoTDeviceCredentialHooks;

#[async_trait]
impl ModelHooks for IoTDeviceCredentialHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_missing_str(create_by.data.get("secretKey")) {
            create_by.data.insert(
                "secretKey".to_string(),
                Value::String(Uuid::new_v4().to_string()),
            );
        }
        Ok(OnCreate::new(create_by))
    }
}

#[derive(Debug, Default)]
struct NetworkDeviceRoleHooks;

#[async_trait]
impl ModelHooks for NetworkDeviceRoleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_missing_str(create_by.data.get("key")) {
            let name = extract_str(create_by.data.get("name")).unwrap_or_default();
            create_by
                .data
                .insert("key".to_string(), Value::String(slugify_key(&name, 100)));
        }
        Ok(OnCreate::new(create_by))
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

#[derive(Debug, Default)]
struct InventoryItemHooks;

#[async_trait]
impl ModelHooks for InventoryItemHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_missing_str(create_by.data.get("entityKey")) {
            let entity_type =
                extract_str(create_by.data.get("entityType")).unwrap_or_else(|| "item".to_string());
            let name = extract_str(create_by.data.get("name")).unwrap_or_default();
            let raw = if name.trim().is_empty() {
                format!("{}-{}", entity_type.trim(), Uuid::new_v4().simple())
            } else {
                format!("{}-{}", entity_type.trim(), name.trim())
            };
            create_by.data.insert(
                "entityKey".to_string(),
                Value::String(slugify_key(&raw, 100)),
            );
        }
        Ok(OnCreate::new(create_by))
    }
}

#[derive(Debug, Default)]
struct IncomingRequestSecretHooks;

#[async_trait]
impl ModelHooks for IncomingRequestSecretHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_missing_str(create_by.data.get("secretValue")) {
            create_by.data.insert(
                "secretValue".to_string(),
                Value::String(generate_random_hex_secret()),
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

#[derive(Debug)]
struct MeasurementHooks {
    prefix: &'static str,
}

#[async_trait]
impl ModelHooks for MeasurementHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let key = if is_missing_str(create_by.data.get("key")) {
            let name = extract_str(create_by.data.get("name")).unwrap_or_default();
            let generated = slugify_key(&name, 64);
            create_by
                .data
                .insert("key".to_string(), Value::String(generated.clone()));
            generated
        } else {
            extract_str(create_by.data.get("key"))
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        if is_missing_str(create_by.data.get("metricName")) {
            let metric_name = format!("{}{}", self.prefix, key);
            create_by.data.insert(
                "metricName".to_string(),
                Value::String(metric_name.chars().take(100).collect()),
            );
        }
        if create_by
            .data
            .get("backfillRequestedAt")
            .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "backfillRequestedAt".to_string(),
                Value::String(Utc::now().to_rfc3339()),
            );
        }
        Ok(OnCreate::new(create_by))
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
                Value::String(generate_six_digit_code()),
            );
        }
        Ok(OnCreate::new(create_by))
    }
}

#[derive(Debug, Default)]
struct CustomNotificationChannelHooks;

#[async_trait]
impl ModelHooks for CustomNotificationChannelHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_missing_str(create_by.data.get("secret")) {
            create_by.data.insert(
                "secret".to_string(),
                Value::String(generate_random_hex_secret()),
            );
        }
        Ok(OnCreate::new(create_by))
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

#[derive(Debug, Default)]
struct DataStoreKeyDefaultHooks;

#[async_trait]
impl ModelHooks for DataStoreKeyDefaultHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_missing_str(create_by.data.get("storeKey")) {
            create_by.data.insert(
                "storeKey".to_string(),
                Value::String(format!("manual:{}", Uuid::new_v4())),
            );
        }
        Ok(OnCreate::new(create_by))
    }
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
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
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
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<CustomFieldRenameCarry>() else {
            return Ok(());
        };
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

// ============================================================================
// Part C: Validation & Limit Hooks (#14405 Findings 5, 6, 7)
// ============================================================================

#[derive(Debug, Default)]
struct MonitorStepLimitHooks;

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
struct MonitorTestLimitHooks {
    postgres: Option<PgPool>,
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

fn validate_totp_secret_value(raw: Option<&Value>) -> Result<(), DbError> {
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
struct MonitorSecretTotpHooks;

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

const USER_NOTIFICATION_METHOD_COLUMNS: &[(&str, &str)] = &[
    ("userEmailId", "UserEmail"),
    ("userSmsId", "UserSMS"),
    ("userCallId", "UserCall"),
    ("userWhatsAppId", "UserWhatsApp"),
    ("userTelegramId", "UserTelegram"),
    ("userPushId", "UserPush"),
];

#[derive(Debug, Default)]
struct UserNotificationRuleHooks;

#[async_trait]
impl ModelHooks for UserNotificationRuleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_user_notification_rule(&ctx, &create_by.data, &create_by.props).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_user_notification_rule(&ctx, &update_by.data, &update_by.props).await?;
        Ok(OnUpdate::new(update_by))
    }
}

async fn validate_user_notification_rule(
    ctx: &HookContext<'_>,
    data: &PgRow,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    let mut active_methods: Vec<(&str, &str, String)> = Vec::new();
    for &(col, method_table) in USER_NOTIFICATION_METHOD_COLUMNS {
        if let Some(id) = data.get(col).and_then(relation_id::read) {
            active_methods.push((col, method_table, id));
        }
    }
    if active_methods.len() > 1 {
        return Err(DbError::BadData(
            "A notification rule can target only one notification method at a time.".to_string(),
        ));
    }

    if let Some(mins) = data.get("startAfterMinutes").and_then(Value::as_i64) {
        if mins < 0 {
            return Err(DbError::BadData(
                "startAfterMinutes cannot be negative.".to_string(),
            ));
        }
    }

    let user_id = data
        .get("userId")
        .and_then(relation_id::read)
        .or_else(|| props.user_id.clone());
    let project_id = project_id_of(data, props);

    let mut root = InteractionProps::root();
    root.ignore_hooks = true;

    if let (Some(uid), Some(pid)) = (user_id.as_deref(), project_id.as_deref()) {
        if let Some(tm_table) = find_table("TeamMember") {
            let mut q = Map::new();
            q.insert("projectId".to_string(), Value::String(pid.to_string()));
            q.insert("userId".to_string(), Value::String(uid.to_string()));
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            let found = ctx
                .service
                .find_by(tm_table, q, Some(&sel), None, 0, 1, &root, false)
                .await?;
            if found.rows.is_empty() {
                return Err(DbError::BadData(
                    "Notification rule user is not a member of this project.".to_string(),
                ));
            }
        }
        for (_, method_table, method_id) in active_methods {
            if let Some(mt) = find_table(method_table) {
                let mut q = Map::new();
                q.insert("_id".to_string(), Value::String(method_id));
                let mut sel = Map::new();
                sel.insert("_id".to_string(), Value::Bool(true));
                sel.insert("userId".to_string(), Value::Bool(true));
                let found = ctx
                    .service
                    .find_by(mt, q, Some(&sel), None, 0, 1, &root, false)
                    .await?;
                let owner_ok = found
                    .rows
                    .first()
                    .and_then(|r| r.get("userId"))
                    .and_then(relation_id::read)
                    .is_some_and(|owner| owner.eq_ignore_ascii_case(uid));
                if !owner_ok {
                    return Err(DbError::BadData(
                        "Notification method does not belong to this user.".to_string(),
                    ));
                }
            }
        }
    }
    Ok(())
}

#[derive(Debug, Default)]
struct UserNotificationSettingHooks;

#[async_trait]
impl ModelHooks for UserNotificationSettingHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = project_id_of(&create_by.data, &create_by.props);
        let user_id = create_by
            .data
            .get("userId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.user_id.clone());
        let event_type = extract_str(create_by.data.get("eventType"));
        if let (Some(pid), Some(uid), Some(evt)) = (project_id, user_id, event_type) {
            if !evt.trim().is_empty() {
                let mut q = Map::new();
                q.insert("projectId".to_string(), Value::String(pid));
                q.insert("userId".to_string(), Value::String(uid));
                q.insert("eventType".to_string(), Value::String(evt.clone()));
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
        Ok(OnCreate::new(create_by))
    }
}

#[derive(Debug, Default)]
struct OnCallRuleHooks;

fn validate_on_call_rule_fields(data: &PgRow) -> Result<(), DbError> {
    if data.get("useWorkingHours") == Some(&Value::Bool(true)) {
        if is_missing_str(data.get("workingHoursTimezone")) {
            return Err(DbError::BadData(
                "Working hours timezone is required when working hours are enabled.".to_string(),
            ));
        }
        let has_days = data
            .get("workingHoursDays")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        if data.contains_key("workingHoursDays") && !has_days {
            return Err(DbError::BadData(
                "At least one working day is required when working hours are enabled.".to_string(),
            ));
        }
    }
    if let Some(hold) = data.get("aiAgentHoldTimeInMinutes").and_then(Value::as_i64) {
        if !(1..=1440).contains(&hold) {
            return Err(DbError::BadData(
                "AI hold time must be between 1 and 1440 minutes.".to_string(),
            ));
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for OnCallRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_on_call_rule_fields(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_on_call_rule_fields(&update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }
}

#[derive(Debug, Default)]
struct ReminderIntervalValidationHooks;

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
struct SecurityEventDestinationHooks;

#[async_trait]
impl ModelHooks for SecurityEventDestinationHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if ou_db_pg::find_column(ctx.table, "lastForwardedAt").is_some()
            && create_by
                .data
                .get("lastForwardedAt")
                .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "lastForwardedAt".to_string(),
                Value::String(Utc::now().to_rfc3339()),
            );
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(new_provider) = extract_str(update_by.data.get("provider")) {
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert("provider".to_string(), Value::Bool(true));
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
                .await?;
            for row in rows {
                if let Some(existing) = extract_str(row.get("provider")) {
                    if !existing.eq_ignore_ascii_case(&new_provider) {
                        return Err(DbError::BadData(
                            "The destination provider cannot be changed after creation."
                                .to_string(),
                        ));
                    }
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[derive(Debug, Default)]
struct ThreatIntelFeedHooks;

fn validate_threat_intel_feed(data: &PgRow) -> Result<(), DbError> {
    if let Some(conf) = data
        .get("defaultConfidence")
        .or_else(|| data.get("confidence"))
        .and_then(Value::as_i64)
    {
        if !(0..=100).contains(&conf) {
            return Err(DbError::BadData(
                "Confidence must be between 0 and 100.".to_string(),
            ));
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for ThreatIntelFeedHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_threat_intel_feed(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_threat_intel_feed(&update_by.data)?;
        if (update_by.data.contains_key("feedUrl")
            || update_by.data.contains_key("taxiiUrl")
            || update_by.data.contains_key("collectionId"))
            && ou_db_pg::find_column(ctx.table, "lastSyncedCursor").is_some()
            && !update_by.data.contains_key("lastSyncedCursor")
        {
            update_by
                .data
                .insert("lastSyncedCursor".to_string(), Value::Null);
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[derive(Debug, Clone)]
struct SecurityWatchlistDeleteGuardHooks {
    postgres: Option<PgPool>,
}

#[async_trait]
impl ModelHooks for SecurityWatchlistDeleteGuardHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root {
            return Ok(OnDelete::new(delete_by));
        }
        let mut sel = Map::new();
        sel.insert("_id".to_string(), Value::Bool(true));
        sel.insert("name".to_string(), Value::Bool(true));
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let found = ctx
            .service
            .find_by(
                ctx.table,
                delete_by.query.clone(),
                Some(&sel),
                None,
                0,
                100,
                &root,
                false,
            )
            .await?;
        if let Some(pool) = self.postgres.as_ref() {
            for row in &found.rows {
                let Some(wl_id) = row.get("_id").and_then(relation_id::read) else {
                    continue;
                };
                let wl_name = extract_str(row.get("name")).unwrap_or_else(|| wl_id.clone());
                let used_by_rule: Option<i32> = sqlx::query_scalar(
                    r#"SELECT 1 FROM "DetectionRule"
                       WHERE "deletedAt" IS NULL AND "sigmaRuleYaml" ILIKE $1
                       LIMIT 1"#,
                )
                .bind(format!("%{wl_id}%"))
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
                if used_by_rule.is_some() {
                    return Err(DbError::BadData(format!(
                        "Watchlist \"{wl_name}\" is referenced by a detection rule and cannot be deleted."
                    )));
                }
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

#[derive(Debug, Clone)]
struct SecurityWatchlistItemHooks {
    postgres: Option<PgPool>,
}

struct WatchlistDeleteCarry(Vec<String>);

#[async_trait]
impl ModelHooks for SecurityWatchlistItemHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(raw_val) = extract_str(create_by.data.get("value")) else {
            return Err(DbError::BadData(
                "Watchlist item value is required.".to_string(),
            ));
        };
        let trimmed = raw_val.trim().to_string();
        if trimmed.is_empty() {
            return Err(DbError::BadData(
                "Watchlist item value is required.".to_string(),
            ));
        }
        create_by
            .data
            .insert("value".to_string(), Value::String(trimmed.clone()));

        if let Some(wl_id) = create_by
            .data
            .get("securityWatchlistId")
            .and_then(relation_id::read)
        {
            let mut root = InteractionProps::root();
            root.ignore_hooks = true;
            if !create_by.props.is_root {
                if let Some(wl_table) = find_table("SecurityWatchlist") {
                    let mut wq = Map::new();
                    wq.insert("_id".to_string(), Value::String(wl_id.clone()));
                    let mut wsel = Map::new();
                    wsel.insert("_id".to_string(), Value::Bool(true));
                    if ou_db_pg::find_column(wl_table, "sourceType").is_some() {
                        wsel.insert("sourceType".to_string(), Value::Bool(true));
                    }
                    let wl_rows = ctx
                        .service
                        .find_by(wl_table, wq, Some(&wsel), None, 0, 1, &root, false)
                        .await?;
                    if let Some(src) = wl_rows
                        .rows
                        .first()
                        .and_then(|r| extract_str(r.get("sourceType")))
                    {
                        if !src.eq_ignore_ascii_case("Manual") && !src.trim().is_empty() {
                            return Err(DbError::BadData(
                                "Items cannot be added manually to a feed-managed watchlist."
                                    .to_string(),
                            ));
                        }
                    }
                }
            }
            let mut dup_q = Map::new();
            dup_q.insert("securityWatchlistId".to_string(), Value::String(wl_id));
            dup_q.insert("value".to_string(), Value::String(trimmed));
            let mut dsel = Map::new();
            dsel.insert("_id".to_string(), Value::Bool(true));
            let dup = ctx
                .service
                .find_by(ctx.table, dup_q, Some(&dsel), None, 0, 1, &root, false)
                .await?;
            if !dup.rows.is_empty() {
                return Err(DbError::BadData(
                    "This value is already in the watchlist.".to_string(),
                ));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pool), Some(wl_id)) = (
            self.postgres.as_ref(),
            created
                .get("securityWatchlistId")
                .and_then(relation_id::read),
        ) {
            refresh_watchlist_value_count(pool, &wl_id).await?;
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut sel = Map::new();
        sel.insert("_id".to_string(), Value::Bool(true));
        sel.insert("securityWatchlistId".to_string(), Value::Bool(true));
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                delete_by.query.clone(),
                Some(&sel),
                None,
                0,
                1_000,
                &root,
                false,
            )
            .await?;
        let wl_ids: Vec<String> = rows
            .rows
            .iter()
            .filter_map(|r| r.get("securityWatchlistId").and_then(relation_id::read))
            .collect();
        if wl_ids.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(WatchlistDeleteCarry(wl_ids)),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let (Some(pool), Some(WatchlistDeleteCarry(ids))) = (
            self.postgres.as_ref(),
            on_delete.carry_forward.take::<WatchlistDeleteCarry>(),
        ) {
            let mut seen = HashSet::new();
            for id in ids {
                if seen.insert(id.to_ascii_lowercase()) {
                    refresh_watchlist_value_count(pool, &id).await?;
                }
            }
        }
        Ok(())
    }
}

async fn refresh_watchlist_value_count(pool: &PgPool, wl_id: &str) -> Result<(), DbError> {
    let Ok(id) = Uuid::parse_str(wl_id) else {
        return Ok(());
    };
    sqlx::query(
        r#"UPDATE "SecurityWatchlist"
           SET "valueCount" = (
               SELECT COUNT(*)::integer FROM "SecurityWatchlistItem"
               WHERE "securityWatchlistId" = $1 AND "deletedAt" IS NULL
           ), "updatedAt" = now()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    Ok(())
}

#[derive(Debug, Default)]
struct DataSecurityIssueHooks;

#[async_trait]
impl ModelHooks for DataSecurityIssueHooks {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.is_root {
            return Ok(OnUpdate::new(update_by));
        }
        let now = Utc::now();
        if let Some(raw_status) = extract_str(update_by.data.get("status")) {
            let status = raw_status.trim();
            if status.eq_ignore_ascii_case("Accepted")
                || status.eq_ignore_ascii_case("AcceptedRisk")
            {
                let reason = extract_str(update_by.data.get("acceptedReason"))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if reason.is_empty() {
                    return Err(DbError::BadData(
                        "Say why the risk is accepted.".to_string(),
                    ));
                }
                update_by
                    .data
                    .insert("acceptedReason".to_string(), Value::String(reason));
                let until_str =
                    extract_str(update_by.data.get("acceptedUntil")).ok_or_else(|| {
                        DbError::BadData(
                            "Choose the date the accepted risk expires on.".to_string(),
                        )
                    })?;
                let until = DateTime::parse_from_rfc3339(until_str.trim())
                    .map(|dt| dt.with_timezone(&Utc))
                    .map_err(|_| {
                        DbError::BadData(
                            "Choose the date the accepted risk expires on.".to_string(),
                        )
                    })?;
                if until <= now {
                    return Err(DbError::BadData(
                        "An accepted risk expires in the future.".to_string(),
                    ));
                }
                if until > now + ChronoDuration::days(MAX_ACCEPTANCE_IN_DAYS) {
                    return Err(DbError::BadData(
                        "A risk can be accepted for at most a year; accept it again when it expires."
                            .to_string(),
                    ));
                }
            } else {
                update_by
                    .data
                    .insert("acceptedReason".to_string(), Value::Null);
                update_by
                    .data
                    .insert("acceptedUntil".to_string(), Value::Null);
            }
            if !(status.eq_ignore_ascii_case("NotAnIssue")
                || status.eq_ignore_ascii_case("Not an issue"))
            {
                update_by
                    .data
                    .insert("notAnIssueReason".to_string(), Value::Null);
            }
        } else if update_by.data.contains_key("acceptedReason")
            || update_by.data.contains_key("acceptedUntil")
        {
            return Err(DbError::BadData(
                "Accept the risk by setting the issue's status to Accepted, with a reason and an expiry date."
                    .to_string(),
            ));
        } else if update_by.data.contains_key("notAnIssueReason") {
            return Err(DbError::BadData(
                "Say an issue is not an issue by setting its status to Not an issue, with the reason."
                    .to_string(),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[derive(Debug, Default)]
struct AutoRemediationRuleHooks;

fn validate_auto_remediation_rule(data: &PgRow) -> Result<(), DbError> {
    if let Some(wait) = data.get("onlyIfOpenAfterMinutes").and_then(Value::as_i64) {
        if !(0..=10_080).contains(&wait) {
            return Err(DbError::BadData(
                "onlyIfOpenAfterMinutes must be between 0 and 10080 minutes (7 days).".to_string(),
            ));
        }
    }
    if let Some(ctx_str) = extract_str(data.get("aiContext")) {
        if ctx_str.len() > 20_000 {
            return Err(DbError::BadData(
                "AI context cannot exceed 20,000 characters.".to_string(),
            ));
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for AutoRemediationRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_auto_remediation_rule(&create_by.data)?;
        if is_missing_str(create_by.data.get("remediationAction")) {
            create_by.data.insert(
                "remediationAction".to_string(),
                Value::String("Investigate".to_string()),
            );
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_auto_remediation_rule(&update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }
}

#[derive(Debug, Default)]
struct CodeRepositoryHooks;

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
pub const BUILT_IN_TEAM_DELETE_MESSAGE: &str =
    "This team comes with every project and can't be deleted.";

/// Refusal when adding owners to a built-in project team (`BuiltInTeam.BUILT_IN_TEAM_OWNERS_MESSAGE`).
pub const BUILT_IN_TEAM_OWNERS_MESSAGE: &str =
    "This team comes with every project and can't have owners.";

/// Refusal when mutating teams while SCIM Push Groups manages the project.
pub const SCIM_PUSH_GROUPS_CREATE_TEAM_MESSAGE: &str =
    "Cannot create teams while SCIM Push Groups is enabled for this project. Disable Push Groups to manage teams from OneUptime.";

/// Refusal when deleting teams while SCIM Push Groups manages the project.
pub const SCIM_PUSH_GROUPS_DELETE_TEAM_MESSAGE: &str =
    "Cannot delete teams while SCIM Push Groups is enabled for this project. Disable Push Groups to manage teams from OneUptime.";

/// Refusal when a non-root caller attempts to set `User.newUnverifiedTemporaryEmail` directly.
pub const PENDING_EMAIL_NOT_WRITABLE_MESSAGE: &str = "A new email address waits until it is confirmed, so it cannot be set directly. Change your email address to send a new address a link.";

/// Refusal when a non-root, non-master-admin caller tries to change another user's email address.
pub const OWN_EMAIL_ONLY_MESSAGE: &str = "You can only change your own email address.";

async fn is_scim_push_groups_enabled(
    ctx: &HookContext<'_>,
    project_id: &str,
) -> Result<bool, DbError> {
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
struct TeamBuiltInProtectionHooks;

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
        if !create_by.props.is_root && is_scim_push_groups_enabled(&ctx, &project_id).await? {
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
                        && is_scim_push_groups_enabled(&ctx, &pid).await?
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
struct TeamOwnerBuiltInGuardHooks;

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
enum BlockedEmailDomains {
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
struct UserEmailChangeHooks {
    blocked_email_domains: BlockedEmailDomains,
}

#[async_trait]
impl ModelHooks for UserEmailChangeHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root {
            if let Some(pending) = update_by.data.get("newUnverifiedTemporaryEmail") {
                let is_empty = pending.is_null()
                    || pending.as_str().is_some_and(|s| s.trim().is_empty())
                    || pending
                        .as_object()
                        .and_then(|o| o.get("value"))
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.trim().is_empty());
                if !is_empty {
                    return Err(DbError::BadData(
                        PENDING_EMAIL_NOT_WRITABLE_MESSAGE.to_string(),
                    ));
                }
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
        update_by.data.remove("email");
        update_by.data.insert(
            "newUnverifiedTemporaryEmail".to_string(),
            Value::String(requested.clone()),
        );
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(PendingEmailChangeCarry {
                user_id,
                new_email: requested,
            }),
        ))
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
            row.insert(
                "expires".to_string(),
                Value::String((Utc::now() + ChronoDuration::hours(24)).to_rfc3339()),
            );
            let _ = ctx
                .service
                .create(evt_table, row, &InteractionProps::root(), Vec::new())
                .await;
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
}
