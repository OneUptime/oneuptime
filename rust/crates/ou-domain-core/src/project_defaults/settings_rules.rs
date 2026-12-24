//! Project creation defaults and synchronous settings validation rules.

use super::*;
use ou_model_hooks::js;
pub(super) use ou_security::log_parsers::access_log_format::MAX_ACCESS_LOG_FORMAT_LENGTH;

// ============================================================================
// Project creation defaults & settings validation rules (`ProjectService.ts`)
// ============================================================================

/// The 8 per-feature AI switches a new project starts with ON
/// (`ProjectService.NEW_PROJECT_AI_DEFAULT_COLUMNS`).
pub const NEW_PROJECT_AI_DEFAULT_COLUMNS: &[&str] = &[
    "enableAutomaticIncidentInvestigation",
    "enableAutomaticAlertInvestigation",
    "enableAutomaticSecurityCaseTriage",
    "enableAutomaticSecurityCaseResponse",
    "enableAutomaticDataSecurityAi",
    "enableAutomaticPostmortemDraft",
    "enableAiInsights",
    "autoArchiveNonActionableExceptions",
];

/// Default number prefixes for a newly created project (`NUMBER_PREFIX_COLUMNS`).
pub const NUMBER_PREFIX_COLUMNS: &[(&str, &str, &str)] = &[
    ("incidentNumberPrefix", "Incident Number Prefix", "INC-"),
    (
        "incidentEpisodeNumberPrefix",
        "Incident Episode Number Prefix",
        "IE-",
    ),
    ("alertNumberPrefix", "Alert Number Prefix", "ALT-"),
    (
        "alertEpisodeNumberPrefix",
        "Alert Episode Number Prefix",
        "AE-",
    ),
    (
        "scheduledMaintenanceNumberPrefix",
        "Scheduled Maintenance Number Prefix",
        "SM-",
    ),
    (
        "securityCaseNumberPrefix",
        "Security Case Number Prefix",
        "CASE-",
    ),
];

/// Metadata for each numbered record kind (`NUMBERED_RECORD_KINDS`).
pub const NUMBERED_RECORD_KINDS: &[(&str, &str, &str, &str)] = &[
    (
        "incidentCounter",
        "incidentNumbersStartAt",
        "Incident Numbers Start At",
        "incident",
    ),
    (
        "incidentEpisodeCounter",
        "incidentEpisodeNumbersStartAt",
        "Incident Episode Numbers Start At",
        "incident episode",
    ),
    (
        "alertCounter",
        "alertNumbersStartAt",
        "Alert Numbers Start At",
        "alert",
    ),
    (
        "alertEpisodeCounter",
        "alertEpisodeNumbersStartAt",
        "Alert Episode Numbers Start At",
        "alert episode",
    ),
    (
        "scheduledMaintenanceCounter",
        "scheduledMaintenanceNumbersStartAt",
        "Scheduled Maintenance Numbers Start At",
        "maintenance event",
    ),
    (
        "securityCaseCounter",
        "securityCaseNumbersStartAt",
        "Security Case Numbers Start At",
        "security case",
    ),
];

/// Allowed positive day choices for resolved incident & alert retention
/// (`RESOLVED_RECORD_RETENTION_CHOICES_IN_DAYS`). `0` means keep forever.
pub const RESOLVED_RECORD_RETENTION_CHOICES_IN_DAYS: &[i64] = &[30, 60, 90, 180, 365, 730, 1095];

/// Allowed positive day choices for discovered device retention
/// (`DISCOVERED_DEVICE_RETENTION_CHOICES_IN_DAYS`). `0` means keep forever.
pub const DISCOVERED_DEVICE_RETENTION_CHOICES_IN_DAYS: &[i64] = &[7, 14, 30, 60, 90, 180, 365];

/// Exact message when a creator already has a project with the same name.
pub const DUPLICATE_PROJECT_NAME_MESSAGE: &str =
    "You already have a project with the same name. Choose another name.";

/// Exact message when `keepIncidentsInPostmortemStatusIds` contains a status
/// that does not belong to the project.
pub const KEPT_POSTMORTEM_STATUS_NOT_THE_PROJECTS_MESSAGE: &str = "One of the postmortem statuses that keep an incident is not one of this project's. Pick them from the project's own postmortem statuses.";

/// Exact message when turning on `requireIncomingRequestSecret` without any secret.
pub const NO_INCOMING_REQUEST_SECRET_TO_REQUIRE_MESSAGE: &str = "This project has no incoming request secret yet, so requiring one would refuse every request to its Incoming Request monitors. Create a secret, send it from your senders, then turn this on.";

/// Exact message when turning on `requireIncomingRequestSecret` without a covering secret.
pub const NO_COVERING_INCOMING_REQUEST_SECRET_MESSAGE: &str = "None of this project's incoming request secrets covers a monitor yet, so requiring one would refuse every request to its Incoming Request monitors. Give a secret the monitors or labels it is for, or create one for all monitors, then turn this on.";

/// Exact message when deleting the last covering incoming request secret of a requiring project.
pub const LAST_INCOMING_REQUEST_SECRET_MESSAGE: &str = "This is the project's last incoming request secret that covers a monitor, and the project requires one on every incoming request, so deleting it would refuse every request to its Incoming Request monitors. Create another secret first, or turn off \"Require a secret on every request\".";

/// Exact message when turning on `requireOnCallPolicyWhenDeclaringIncident` without an active policy.
pub const NO_ACTIVE_ON_CALL_POLICY_TO_TURN_ON_MESSAGE: &str = "Create an active on-call policy before requiring one when declaring an incident, otherwise nobody will be able to declare incidents.";

/// Exact message when turning on `requireApprovalForIncidentPublicNotes` without an approver.
pub const NO_INCIDENT_PUBLIC_NOTE_APPROVER_MESSAGE: &str = "Add who approves incident public notes before you turn on approval: nobody could approve a note otherwise.";

/// Exact message when turning on `requireApprovalForScheduledMaintenancePublicNotes` without an approver.
pub const NO_MAINTENANCE_PUBLIC_NOTE_APPROVER_MESSAGE: &str = "Add who approves scheduled maintenance public notes before you turn on approval: nobody could approve a note otherwise.";

/// Exact message when writing `callVoice` on OneUptime Cloud.
pub const PROJECT_CALL_VOICE_NOT_ON_CLOUD_MESSAGE: &str = "On OneUptime Cloud, calls through OneUptime's Twilio account speak with OneUptime's voice. To choose the voice of your project's calls, add a Twilio config of your own in Project Settings > Notifications > Notification Channels, and choose its call voice.";

/// Exact message when writing `callVoice` while `letProjectsChooseCallVoice` is off.
pub const PROJECT_CALL_VOICE_NOT_OFFERED_MESSAGE: &str = "This server does not let projects choose the voice of their calls through its Twilio account, so they speak with the server's voice. A master admin can let projects choose in Admin Dashboard > Settings > Call and SMS. A Twilio config of the project's own has a voice of its own.";

/// Offered Twilio call voices (`CALL_VOICE_VALUES`).
pub const CALL_VOICE_VALUES: &[&str] = &[
    "Polly.Joanna-Neural",
    "Polly.Matthew-Neural",
    "Polly.Amy-Neural",
    "Polly.Brian-Neural",
    "Google.en-US-Neural2-F",
    "Google.en-US-Neural2-J",
];

pub(super) const MAX_TELEMETRY_RETENTION_DAYS: i64 = 3650;
/// What the settings call the days a project keeps telemetry without days of its own.
pub(super) const DEFAULT_TELEMETRY_RETENTION_TITLE: &str = "Default Telemetry Retention (Days)";
pub(super) const MAX_NUMBER_PREFIX_LENGTH: usize = 20;
pub(super) const MAX_NEXT_NUMBER: i64 = 1_000_000_000;
pub(super) const MAX_AI_CONTEXT_CHARACTERS: usize = 20_000;
pub(super) const MIN_RISK_CASE_THRESHOLD: i64 = 10;
pub(super) const MAX_RISK_CASE_THRESHOLD: i64 = 10_000;
pub(super) const MIN_AUTO_RESPONSE_BLOCKS_PER_HOUR: i64 = 1;
pub(super) const MAX_AUTO_RESPONSE_BLOCKS_PER_HOUR: i64 = 500;
pub(super) const MIN_SECURITY_CASE_AI_HOLD_MINUTES: i64 = 1;
pub(super) const MAX_SECURITY_CASE_AI_HOLD_MINUTES: i64 = 30;
pub(super) const AUDIT_LOG_MIN_RETENTION_DAYS: i64 = 7;
pub(super) const AUDIT_LOG_MAX_RETENTION_DAYS: i64 = 180;
pub(super) const CALL_MESSAGE_TEMPLATE_MAX_LENGTH: usize = 500;
pub(super) const MAX_TRUSTED_PROXIES: usize = 500;
pub(super) const MAX_TRUSTED_PROXIES_TEXT_LENGTH: usize = 64 * 1024;
pub(super) const MAX_DEFAULT_TABLE_COLUMNS_TABLES: usize = 500;
pub(super) const MAX_TABLE_KEY_LENGTH: usize = 200;
pub(super) const MAX_TABLE_LAYOUT_COLUMN_IDS: usize = 300;
pub(super) const MAX_TABLE_COLUMN_ID_LENGTH: usize = 300;
pub(super) const MAX_PAGING_LADDER_DEFAULT_STEPS: usize = 20;
pub(super) const MAX_PAGING_LADDER_WAIT_IN_MINUTES: i64 = 1440;
pub(super) const MAX_KEPT_POSTMORTEM_STATUSES: usize = 50;
pub(super) const MAX_DATA_RESIDENCY_LENGTH: usize = 100;
pub(super) const MAX_TELEMETRY_BUDGET_VALUE: f64 = 1_000_000.0;

pub(super) const NETWORK_TOPOLOGY_LAYOUTS: &[&str] =
    &["force", "tiered", "radial", "star", "parentChild"];

pub(super) const CALL_MESSAGE_VARIABLES: &[&str] = &[
    "title",
    "severity",
    "resourcesAffected",
    "state",
    "number",
    "description",
];

pub(super) const PAGING_LADDER_DEFAULT_CHANNELS: &[&str] = &[
    "Push",
    "Email",
    "SMS",
    "Call",
    "WhatsApp",
    "Telegram",
    "Slack",
    "Microsoft Teams",
    "Mattermost",
    "Webhook",
];

pub(super) const REPEAT_EVERY_MINUTES_OPTIONS: &[i64] = &[1, 2, 3, 5, 10, 15, 30];

pub(super) const TELEMETRY_BUDGET_OVERRIDE_COLUMNS: &[&str] = &[
    "logsDailyIngestionBudgetInGB",
    "tracesDailyIngestionBudgetInGB",
    "metricsDailyIngestionBudgetInGB",
    "profilesDailyIngestionBudgetInGB",
    "securityEventsDailyIngestionBudgetInGB",
    "logsIngestionRateLimitInMBPerSecond",
    "tracesIngestionRateLimitInMBPerSecond",
    "metricsIngestionRateLimitInMBPerSecond",
    "profilesIngestionRateLimitInMBPerSecond",
    "securityEventsIngestionRateLimitInMBPerSecond",
    "totalDailyIngestionBudgetInGB",
    "totalIngestionRateLimitInMBPerSecond",
];

pub(super) const TELEMETRY_BUDGET_PROJECT_SHARE_COLUMNS: &[&str] = &[
    "projectLogsDailyIngestionBudgetInGB",
    "projectTracesDailyIngestionBudgetInGB",
    "projectMetricsDailyIngestionBudgetInGB",
    "projectProfilesDailyIngestionBudgetInGB",
    "projectSecurityEventsDailyIngestionBudgetInGB",
];

pub(super) const UTM_AND_ATTRIBUTION_COLUMNS: &[&str] = &[
    "utmCampaign",
    "utmSource",
    "utmMedium",
    "utmTerm",
    "utmContent",
    "utmId",
    "utmSourcePlatform",
    "utmCreativeFormat",
    "utmMarketingTactic",
    "gadSource",
    "gadCampaignId",
    "utmUrl",
    "clickIds",
    "firstTouchAttribution",
];

pub(super) fn coerce_i64(val: &Value) -> Option<i64> {
    match val {
        Value::Number(n) => n.as_i64().or_else(|| {
            let f = n.as_f64()?;
            (f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64)
                .then_some(f as i64)
        }),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            let bytes = trimmed.as_bytes();
            let rest = if bytes.first() == Some(&b'-') {
                &trimmed[1..]
            } else {
                trimmed
            };
            if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            trimmed.parse::<i64>().ok()
        }
        _ => None,
    }
}

pub(super) fn coerce_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<f64>().ok().filter(|f| f.is_finite())
        }
        _ => None,
    }
}

pub(super) fn format_commas(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    let formatted: String = out.chars().rev().collect();
    if neg {
        format!("-{formatted}")
    } else {
        formatted
    }
}

/// Applies all Node `ProjectService.onBeforeCreate` new-project defaults
/// (prefixes, 8 AI switches ON, `enableSecurityRiskCases = true`,
/// `securityTrustPrivateAddresses = false`, `requireUniqueNames = true`)
/// without overriding values explicitly set by the create request.
pub fn apply_new_project_defaults(data: &mut PgRow) {
    for &(column, _, default_prefix) in NUMBER_PREFIX_COLUMNS {
        let missing_or_empty = match data.get(column) {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.trim().is_empty(),
            _ => false,
        };
        if missing_or_empty {
            data.insert(
                column.to_string(),
                Value::String(default_prefix.to_string()),
            );
        }
    }

    for &column in NEW_PROJECT_AI_DEFAULT_COLUMNS {
        if data.get(column).is_none_or(Value::is_null) {
            data.insert(column.to_string(), Value::Bool(true));
        }
    }

    if data
        .get("enableSecurityRiskCases")
        .is_none_or(Value::is_null)
    {
        data.insert("enableSecurityRiskCases".to_string(), Value::Bool(true));
    }
    if data
        .get("securityTrustPrivateAddresses")
        .is_none_or(Value::is_null)
    {
        data.insert(
            "securityTrustPrivateAddresses".to_string(),
            Value::Bool(false),
        );
    }
    if data.get("requireUniqueNames").is_none_or(Value::is_null) {
        data.insert("requireUniqueNames".to_string(), Value::Bool(true));
    }
}

/// Validates and normalizes all synchronous project settings on create and
/// update, matching Node's `ProjectService.onBeforeCreate` / `onBeforeUpdate`.
pub fn validate_project_settings(
    data: &mut PgRow,
    billing_enabled: bool,
    is_create: bool,
) -> Result<(), DbError> {
    apply_data_residency_rules(data, billing_enabled)?;
    apply_number_prefix_rules(data)?;
    apply_next_number_rules(data)?;
    apply_ai_daily_limit_rules(data, billing_enabled)?;
    apply_ai_run_limit_rules(data)?;
    apply_telemetry_ingestion_budget_rules(data)?;
    apply_telemetry_retention_days_rules(data)?;
    apply_ai_context_rules(data)?;
    apply_security_risk_rules(data)?;
    apply_security_automatic_response_limit_rules(data)?;
    apply_security_case_ai_hold_rules(data, is_create)?;
    apply_security_trusted_proxy_rules(data)?;
    apply_security_access_log_format_rules(data)?;
    apply_default_network_topology_layout_rules(data)?;
    apply_discovered_device_retention_rules(data)?;
    apply_resolved_record_retention_rules(data)?;
    apply_default_table_columns_rules(data)?;
    apply_default_paging_ladder_rules(data)?;
    apply_audit_log_retention_rules(data)?;
    apply_call_message_template_rules(data)?;
    Ok(())
}

pub(super) fn apply_data_residency_rules(
    data: &mut PgRow,
    billing_enabled: bool,
) -> Result<(), DbError> {
    let Some(raw) = data.get("dataResidency").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(s) = raw.as_str() else {
        return Err(DbError::BadData("Data residency must be text.".to_string()));
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        data.insert("dataResidency".to_string(), Value::Null);
        return Ok(());
    }
    if trimmed.chars().count() > MAX_DATA_RESIDENCY_LENGTH {
        return Err(DbError::BadData(format!(
            "Data residency cannot be more than {MAX_DATA_RESIDENCY_LENGTH} characters."
        )));
    }
    if !billing_enabled {
        return Err(DbError::BadData(
            "Data residency can only be set when billing is enabled.".to_string(),
        ));
    }
    data.insert(
        "dataResidency".to_string(),
        Value::String(trimmed.to_string()),
    );
    Ok(())
}

pub(super) fn is_allowed_prefix_char(c: char) -> bool {
    c.is_alphabetic()
        || c.is_numeric()
        || matches!(c, '_' | '.' | ':' | '#' | '/' | '-')
        || matches!(
            c as u32,
            0x0300..=0x036F | 0x0900..=0x097F | 0x0980..=0x09FF
        )
}

pub(super) fn apply_number_prefix_rules(data: &mut PgRow) -> Result<(), DbError> {
    for &(column, title, _) in NUMBER_PREFIX_COLUMNS {
        let Some(raw) = data.get(column).cloned() else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        let Some(s) = raw.as_str() else {
            return Err(DbError::BadData(format!(
                "{title}: Use only letters, numbers and - _ . / : # (no spaces)."
            )));
        };
        let trimmed = s.trim();
        if trimmed.is_empty() {
            data.insert(column.to_string(), Value::Null);
            continue;
        }
        if trimmed.chars().count() > MAX_NUMBER_PREFIX_LENGTH {
            return Err(DbError::BadData(format!(
                "{title}: Use 20 characters or fewer."
            )));
        }
        if !trimmed.chars().all(is_allowed_prefix_char) {
            return Err(DbError::BadData(format!(
                "{title}: Use only letters, numbers and - _ . / : # (no spaces)."
            )));
        }
        if trimmed.chars().last().is_some_and(|c| c.is_numeric()) {
            return Err(DbError::BadData(format!(
                "{title}: End with a letter or a symbol such as -. A digit at the end runs into the number: SEV1 would make SEV142."
            )));
        }
        data.insert(column.to_string(), Value::String(trimmed.to_string()));
    }
    Ok(())
}

pub(super) fn apply_next_number_rules(data: &mut PgRow) -> Result<(), DbError> {
    for &(_, starts_at_col, title, _) in NUMBERED_RECORD_KINDS {
        let Some(raw) = data.get(starts_at_col).cloned() else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        if let Some(s) = raw.as_str() {
            if s.trim().is_empty() {
                data.insert(starts_at_col.to_string(), Value::Null);
                continue;
            }
        }
        let Some(num) = coerce_i64(&raw) else {
            return Err(DbError::BadData(format!(
                "{title}: Use a whole number, like 1000."
            )));
        };
        if num < 1 {
            return Err(DbError::BadData(format!(
                "{title}: Use a number of 1 or more."
            )));
        }
        if num > MAX_NEXT_NUMBER {
            return Err(DbError::BadData(format!(
                "{title}: Use a number no higher than 1,000,000,000."
            )));
        }
        data.insert(starts_at_col.to_string(), json!(num));
    }
    Ok(())
}

pub(super) fn apply_ai_daily_limit_rules(
    data: &mut PgRow,
    billing_enabled: bool,
) -> Result<(), DbError> {
    const TOKEN_LIMIT_ERROR: &str = "The daily AI token limit must be a whole number from 1 to 2,000,000,000. Leave it empty for no limit. To turn OneUptime AI off, use Enable AI.";
    const SPEND_LIMIT_ERROR: &str = "The daily AI spend limit must be a whole number of US dollars from 1 to 1,000,000. Leave it empty for no limit. To turn OneUptime AI off, use Enable AI.";
    let specs: [(&str, &str, i64, i64); 2] = [
        ("aiDailyTokenLimit", TOKEN_LIMIT_ERROR, 1, 2_000_000_000),
        ("aiDailySpendLimitInUSD", SPEND_LIMIT_ERROR, 1, 1_000_000),
    ];
    for (col, err_msg, min, max) in specs {
        let Some(raw) = data.get(col).cloned() else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        if let Some(s) = raw.as_str() {
            if s.trim().is_empty() {
                data.insert(col.to_string(), Value::Null);
                continue;
            }
        }
        let Some(num) = coerce_i64(&raw) else {
            return Err(DbError::BadData(err_msg.to_string()));
        };
        if num < min || num > max {
            return Err(DbError::BadData(err_msg.to_string()));
        }
        if col == "aiDailySpendLimitInUSD" && !billing_enabled {
            return Err(DbError::BadData(
                "The daily AI spend limit counts AI credits, which this server does not bill, so it can only be set where billing is enabled. Use the daily AI token limit instead.".to_string(),
            ));
        }
        data.insert(col.to_string(), json!(num));
    }
    Ok(())
}

pub(super) fn apply_ai_run_limit_rules(data: &mut PgRow) -> Result<(), DbError> {
    let specs: [(&str, &str, i64, i64, bool); 5] = [
        (
            "aiRunMaxModelCalls",
            "The limit of model calls per run",
            1,
            100_000,
            false,
        ),
        (
            "aiRunMaxToolCalls",
            "The limit of tool calls per run",
            1,
            100_000,
            false,
        ),
        (
            "aiRunMaxTokens",
            "The limit of tokens per run",
            1_000,
            2_000_000_000,
            false,
        ),
        (
            "aiRunTimeLimitInMinutes",
            "The time limit per run",
            1,
            1440,
            true,
        ),
        (
            "aiRunCommandTimeLimitInMinutes",
            "The time limit per command",
            1,
            120,
            true,
        ),
    ];
    for (col, label, min, max, is_time) in specs {
        let Some(raw) = data.get(col).cloned() else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        if let Some(s) = raw.as_str() {
            if s.trim().is_empty() {
                data.insert(col.to_string(), Value::Null);
                continue;
            }
        }
        let empty = if is_time {
            "Leave it empty for the default."
        } else {
            "Leave it empty for no limit."
        };
        let Some(num) = coerce_i64(&raw) else {
            return Err(DbError::BadData(format!(
                "{label} must be a whole number from {} to {}. {empty}",
                format_commas(min),
                format_commas(max)
            )));
        };
        if num < min || num > max {
            return Err(DbError::BadData(format!(
                "{label} must be a whole number from {} to {}. {empty}",
                format_commas(min),
                format_commas(max)
            )));
        }
        data.insert(col.to_string(), json!(num));
    }
    Ok(())
}

pub(super) fn apply_telemetry_ingestion_budget_rules(data: &mut PgRow) -> Result<(), DbError> {
    for &col in TELEMETRY_BUDGET_OVERRIDE_COLUMNS {
        let Some(raw) = data.get(col).cloned() else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        if let Some(s) = raw.as_str() {
            if s.trim().is_empty() {
                data.insert(col.to_string(), Value::Null);
                continue;
            }
        }
        let Some(val) = coerce_f64(&raw) else {
            return Err(DbError::BadData(format!(
                "{col} must be a non-negative number up to 1,000,000."
            )));
        };
        if !(0.0..=MAX_TELEMETRY_BUDGET_VALUE).contains(&val) {
            return Err(DbError::BadData(format!(
                "{col} must be a non-negative number up to 1,000,000."
            )));
        }
        data.insert(col.to_string(), json!(val));
    }
    for &col in TELEMETRY_BUDGET_PROJECT_SHARE_COLUMNS {
        let Some(raw) = data.get(col).cloned() else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        if let Some(s) = raw.as_str() {
            if s.trim().is_empty() {
                data.insert(col.to_string(), Value::Null);
                continue;
            }
        }
        let Some(val) = coerce_f64(&raw) else {
            return Err(DbError::BadData(format!(
                "{col} must be a positive number up to 1,000,000."
            )));
        };
        if val <= 0.0 || val > MAX_TELEMETRY_BUDGET_VALUE {
            return Err(DbError::BadData(format!(
                "{col} must be a positive number up to 1,000,000."
            )));
        }
        data.insert(col.to_string(), json!(val));
    }
    Ok(())
}

/// How long a project may keep its telemetry, where 0 is no limit and empty follows the server,
/// and how long it keeps what has no days of its own (`getTelemetryRetentionLimitProblem`).
pub(super) fn apply_telemetry_retention_days_rules(data: &mut PgRow) -> Result<(), DbError> {
    for (column, title, fewest, too_few) in [
        (
            "maxTelemetryRetentionInDays",
            "Maximum Telemetry Retention (Days)",
            0,
            "must be 0 or more days. Use 0 for no limit, or leave it empty for the server maximum.",
        ),
        (
            "defaultTelemetryRetentionInDays",
            DEFAULT_TELEMETRY_RETENTION_TITLE,
            1,
            "must be at least 1\u{a0}day. Leave it empty for 15\u{a0}days.",
        ),
    ] {
        let Some(raw) = data.get(column).filter(|days| !days.is_null()) else {
            continue;
        };
        if raw.as_str().is_some_and(|text| text.trim().is_empty()) {
            data.insert(column.to_string(), Value::Null);
            continue;
        }
        let refused = |why: String| Err(DbError::BadData(format!("{title} {why}")));
        let Some(days) = coerce_i64(raw) else {
            return refused("must be a whole number of days.".to_string());
        };
        if days < fewest {
            return refused(too_few.to_string());
        }
        if days > MAX_TELEMETRY_RETENTION_DAYS {
            let most = format_commas(MAX_TELEMETRY_RETENTION_DAYS);
            return refused(format!("can be at most {most}\u{a0}days."));
        }
        data.insert(column.to_string(), json!(days));
    }
    Ok(())
}

pub(super) fn apply_ai_context_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("aiContext").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData("AI context must be text.".to_string()));
    };
    if text.trim().is_empty() {
        data.insert("aiContext".to_string(), Value::Null);
        return Ok(());
    }
    if text.chars().count() > MAX_AI_CONTEXT_CHARACTERS {
        return Err(DbError::BadData(format!(
            "Project AI context cannot be more than {} characters.",
            format_commas(MAX_AI_CONTEXT_CHARACTERS as i64)
        )));
    }
    Ok(())
}

pub(super) fn apply_security_risk_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("securityRiskCaseThreshold").cloned() else {
        return Ok(());
    };
    let Some(val) = coerce_i64(&raw) else {
        return Err(DbError::BadData(format!(
            "Risk case threshold must be a whole number from {MIN_RISK_CASE_THRESHOLD} to {MAX_RISK_CASE_THRESHOLD}."
        )));
    };
    if !(MIN_RISK_CASE_THRESHOLD..=MAX_RISK_CASE_THRESHOLD).contains(&val) {
        return Err(DbError::BadData(format!(
            "Risk case threshold must be a whole number from {MIN_RISK_CASE_THRESHOLD} to {MAX_RISK_CASE_THRESHOLD}."
        )));
    }
    data.insert("securityRiskCaseThreshold".to_string(), json!(val));
    Ok(())
}

pub(super) fn apply_security_automatic_response_limit_rules(
    data: &mut PgRow,
) -> Result<(), DbError> {
    let Some(raw) = data
        .get("securityAutomaticResponseMaxBlocksPerHour")
        .cloned()
    else {
        return Ok(());
    };
    let Some(val) = coerce_i64(&raw) else {
        return Err(DbError::BadData(
            "Set the hourly limit to a whole number of blocks from 1 to 500.".to_string(),
        ));
    };
    if !(MIN_AUTO_RESPONSE_BLOCKS_PER_HOUR..=MAX_AUTO_RESPONSE_BLOCKS_PER_HOUR).contains(&val) {
        return Err(DbError::BadData(
            "Set the hourly limit to a whole number of blocks from 1 to 500.".to_string(),
        ));
    }
    data.insert(
        "securityAutomaticResponseMaxBlocksPerHour".to_string(),
        json!(val),
    );
    Ok(())
}

pub(super) fn apply_security_case_ai_hold_rules(
    data: &mut PgRow,
    is_create: bool,
) -> Result<(), DbError> {
    if is_create
        && data
            .get("securityCaseAiHoldBelowPriorityId")
            .is_some_and(|v| !v.is_null())
    {
        return Err(DbError::BadData(
            "Pick the priority OneUptime AI responds first below once the project has its case priorities.".to_string(),
        ));
    }
    let Some(raw) = data.get("securityCaseAiHoldMinutes").cloned() else {
        return Ok(());
    };
    let Some(val) = coerce_i64(&raw) else {
        return Err(DbError::BadData(format!(
            "OneUptime AI holds a case's alerts for a whole number of minutes from {MIN_SECURITY_CASE_AI_HOLD_MINUTES} to {MAX_SECURITY_CASE_AI_HOLD_MINUTES}."
        )));
    };
    if !(MIN_SECURITY_CASE_AI_HOLD_MINUTES..=MAX_SECURITY_CASE_AI_HOLD_MINUTES).contains(&val) {
        return Err(DbError::BadData(format!(
            "OneUptime AI holds a case's alerts for a whole number of minutes from {MIN_SECURITY_CASE_AI_HOLD_MINUTES} to {MAX_SECURITY_CASE_AI_HOLD_MINUTES}."
        )));
    }
    data.insert("securityCaseAiHoldMinutes".to_string(), json!(val));
    Ok(())
}

pub(super) fn parse_trusted_proxy_entry(raw: &str) -> Result<(String, bool), ()> {
    let trimmed = raw.trim();
    if let Some((addr_str, prefix_str)) = trimmed.split_once('/') {
        let ip: IpAddr = addr_str.trim().parse().map_err(|_| ())?;
        let prefix: u8 = prefix_str.trim().parse().map_err(|_| ())?;
        match ip {
            IpAddr::V4(v4) => {
                if prefix > 32 {
                    return Err(());
                }
                let mask = if prefix == 0 {
                    0u32
                } else {
                    !0u32 << (32 - prefix)
                };
                let net = std::net::Ipv4Addr::from(u32::from(v4) & mask);
                let too_broad = prefix < 8;
                Ok((format!("{net}/{prefix}"), too_broad))
            }
            IpAddr::V6(v6) => {
                if prefix > 128 {
                    return Err(());
                }
                let mask = if prefix == 0 {
                    0u128
                } else {
                    !0u128 << (128 - prefix)
                };
                let net = std::net::Ipv6Addr::from(u128::from(v6) & mask);
                let too_broad = prefix < 16;
                Ok((format!("{net}/{prefix}"), too_broad))
            }
        }
    } else {
        let ip: IpAddr = trimmed.parse().map_err(|_| ())?;
        Ok((ip.to_string(), false))
    }
}

pub(super) fn apply_security_trusted_proxy_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("securityTrustedProxies").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(
            "Trusted Proxies must be text: one IP address or range a line.".to_string(),
        ));
    };
    if text.len() > MAX_TRUSTED_PROXIES_TEXT_LENGTH {
        return Err(DbError::BadData(
            "Trusted Proxies is too long. Use ranges, such as 203.0.113.0/24, for a block of addresses.".to_string(),
        ));
    }

    let mut normalized: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for line in text.lines() {
        let without_comment = line.split('#').next().unwrap_or(line);
        for part in without_comment.split(',') {
            let entry = part.trim();
            if entry.is_empty() {
                continue;
            }
            match parse_trusted_proxy_entry(entry) {
                Err(()) => {
                    let quoted: String = if entry.chars().count() > 60 {
                        let prefix: String = entry.chars().take(59).collect();
                        format!("{prefix}…")
                    } else {
                        entry.to_string()
                    };
                    return Err(DbError::BadData(format!(
                        "\"{quoted}\" is not an IP address or a range. Write an address, such as 203.0.113.7, or a range, such as 203.0.113.0/24."
                    )));
                }
                Ok((canon, true)) => {
                    return Err(DbError::BadData(format!(
                        "{canon} covers too much of the internet to be a proxy. List your proxy's own addresses or ranges, such as 203.0.113.0/24."
                    )));
                }
                Ok((canon, false)) => {
                    if seen.insert(canon.clone()) {
                        normalized.push(canon);
                    }
                }
            }
        }
    }

    if normalized.len() > MAX_TRUSTED_PROXIES {
        return Err(DbError::BadData(format!(
            "Trusted Proxies can hold {MAX_TRUSTED_PROXIES} addresses and ranges. Use ranges, such as 203.0.113.0/24, for a block of addresses."
        )));
    }

    if normalized.is_empty() {
        data.insert("securityTrustedProxies".to_string(), Value::Null);
    } else {
        data.insert(
            "securityTrustedProxies".to_string(),
            Value::String(normalized.join("\n")),
        );
    }
    Ok(())
}

pub(super) fn apply_security_access_log_format_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("securityAccessLogFormat").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(
            "Your access log format must be text: an nginx log_format.".to_string(),
        ));
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        data.insert("securityAccessLogFormat".to_string(), Value::Null);
        return Ok(());
    }
    if js::length(trimmed) > MAX_ACCESS_LOG_FORMAT_LENGTH {
        return Err(DbError::BadData(format!(
            "Your log format is too long. OneUptime reads one of up to {MAX_ACCESS_LOG_FORMAT_LENGTH} characters."
        )));
    }
    let haproxy_words = [
        "log-format ",
        "option httplog",
        "option httpslog",
        "%ci",
        "%[src",
        "%{+Q}r",
        "%ST",
        "%tsc",
    ];
    if !trimmed.contains('$') && haproxy_words.iter().any(|w| trimmed.contains(w)) {
        return Err(DbError::BadData(
            "This is an HAProxy log format. OneUptime reads HAProxy's httplog and httpslog lines as they are, so leave this empty.".to_string(),
        ));
    }

    // Check unclosed quotes matching nginx directive quoting.
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            let quote = ch;
            i += 1;
            let mut closed = false;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    closed = true;
                    i += 1;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(DbError::BadData(
                    "A quote in your log format never closes. Paste it as your nginx.conf writes it.".to_string(),
                ));
            }
            continue;
        }
        i += 1;
    }

    // Extract $variable names.
    let mut vars: Vec<String> = Vec::new();
    let bytes = trimmed.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        if bytes[pos] == b'$' {
            let start = pos + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            if end > start {
                vars.push(trimmed[start..end].to_string());
                pos = end;
                continue;
            }
        }
        pos += 1;
    }

    if vars.is_empty() {
        return Err(DbError::BadData(
            "This is no nginx log format: it names no field, such as $remote_addr.".to_string(),
        ));
    }
    if !vars
        .iter()
        .any(|v| v == "remote_addr" || v == "realip_remote_addr")
    {
        return Err(DbError::BadData(
            "Your log format must log the address that connected, $remote_addr, so OneUptime can tell whether it was a proxy you trust.".to_string(),
        ));
    }

    data.insert(
        "securityAccessLogFormat".to_string(),
        Value::String(trimmed.to_string()),
    );
    Ok(())
}

pub(super) fn apply_default_network_topology_layout_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("defaultNetworkTopologyLayout").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(
            "The default network topology layout must be text.".to_string(),
        ));
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        data.insert("defaultNetworkTopologyLayout".to_string(), Value::Null);
        return Ok(());
    }
    if !NETWORK_TOPOLOGY_LAYOUTS.contains(&trimmed) {
        return Err(DbError::BadData(format!(
            "The default network topology layout must be one of {}.",
            NETWORK_TOPOLOGY_LAYOUTS.join(", ")
        )));
    }
    data.insert(
        "defaultNetworkTopologyLayout".to_string(),
        Value::String(trimmed.to_string()),
    );
    Ok(())
}

pub(super) fn apply_discovered_device_retention_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("discoveredDeviceRetentionInDays").cloned() else {
        return Ok(());
    };
    let refusal = "Pick how long a discovered device stays once it is no longer seen: 7, 14, 30, 60, 90, 180 or 365 days, or 0 to keep every device.";
    let Some(days) = coerce_i64(&raw) else {
        return Err(DbError::BadData(refusal.to_string()));
    };
    if days != 0 && !DISCOVERED_DEVICE_RETENTION_CHOICES_IN_DAYS.contains(&days) {
        return Err(DbError::BadData(refusal.to_string()));
    }
    data.insert("discoveredDeviceRetentionInDays".to_string(), json!(days));
    Ok(())
}

pub(super) fn apply_resolved_record_retention_rules(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(raw) = data.get("keepIncidentsInPostmortemStatusIds").cloned() {
        if !raw.is_null() {
            let Some(arr) = raw.as_array() else {
                return Err(DbError::BadData(
                    "Pick the postmortem statuses that keep an incident as a list of their ids, or leave it empty for the Completed status.".to_string(),
                ));
            };
            if arr.is_empty() {
                return Err(DbError::BadData(
                    "Pick at least one postmortem status that keeps an incident, or turn off keeping incidents with a completed postmortem.".to_string(),
                ));
            }
            if arr.len() > MAX_KEPT_POSTMORTEM_STATUSES {
                return Err(DbError::BadData(format!(
                    "Pick at most {MAX_KEPT_POSTMORTEM_STATUSES} postmortem statuses that keep an incident."
                )));
            }
            let mut normalized: Vec<Value> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for item in arr {
                let Some(s) = item.as_str() else {
                    return Err(DbError::BadData(
                        "Each postmortem status that keeps an incident is named by its id."
                            .to_string(),
                    ));
                };
                let parsed = Uuid::parse_str(s.trim()).map_err(|_| {
                    DbError::BadData(
                        "Each postmortem status that keeps an incident is named by its id."
                            .to_string(),
                    )
                })?;
                let lower = parsed.to_string();
                if seen.insert(lower.clone()) {
                    normalized.push(Value::String(lower));
                }
            }
            data.insert(
                "keepIncidentsInPostmortemStatusIds".to_string(),
                Value::Array(normalized),
            );
        }
    }

    for (column, noun) in [
        ("incidentRetentionInDays", "incident"),
        ("alertRetentionInDays", "alert"),
    ] {
        let Some(raw) = data.get(column).cloned() else {
            continue;
        };
        let refusal = format!(
            "Pick how long a resolved {noun} is kept: 30, 60, 90, 180, 365, 730 or 1095 days, or 0 to keep every {noun}."
        );
        let Some(days) = coerce_i64(&raw) else {
            return Err(DbError::BadData(refusal));
        };
        if days != 0 && !RESOLVED_RECORD_RETENTION_CHOICES_IN_DAYS.contains(&days) {
            return Err(DbError::BadData(refusal));
        }
        data.insert(column.to_string(), json!(days));
    }
    Ok(())
}

pub(super) fn apply_default_table_columns_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("defaultTableColumns").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(obj) = raw.as_object() else {
        return Err(DbError::BadData(
            "Default table columns must be an object of lists to their columns.".to_string(),
        ));
    };
    if obj.len() > MAX_DEFAULT_TABLE_COLUMNS_TABLES {
        return Err(DbError::BadData(format!(
            "Default table columns can be kept for at most {MAX_DEFAULT_TABLE_COLUMNS_TABLES} lists."
        )));
    }
    let mut cleaned = Map::new();
    for (key, layout_val) in obj {
        if key.trim().is_empty() || key.len() > MAX_TABLE_KEY_LENGTH {
            return Err(DbError::BadData(format!(
                "A list's key must be 1 to {MAX_TABLE_KEY_LENGTH} characters long."
            )));
        }
        let Some(layout_obj) = layout_val.as_object() else {
            return Err(DbError::BadData(format!(
                "The default columns of {key} must be an object with order and hidden."
            )));
        };
        let mut order_out: Vec<Value> = Vec::new();
        let mut hidden_out: Vec<Value> = Vec::new();
        for (list_name, target) in [("order", &mut order_out), ("hidden", &mut hidden_out)] {
            if let Some(ids_val) = layout_obj.get(list_name) {
                let Some(ids) = ids_val.as_array() else {
                    return Err(DbError::BadData(format!(
                        "The {list_name} of {key}'s default columns must be a list of column ids."
                    )));
                };
                if ids.len() > MAX_TABLE_LAYOUT_COLUMN_IDS {
                    return Err(DbError::BadData(format!(
                        "The {list_name} of {key}'s default columns can name at most {MAX_TABLE_LAYOUT_COLUMN_IDS} columns."
                    )));
                }
                let mut seen: HashSet<String> = HashSet::new();
                for id_val in ids {
                    let Some(id_str) = id_val.as_str() else {
                        return Err(DbError::BadData(format!(
                            "Each column id in {key}'s default columns must be text of 1 to {MAX_TABLE_COLUMN_ID_LENGTH} characters."
                        )));
                    };
                    if id_str.is_empty() || id_str.len() > MAX_TABLE_COLUMN_ID_LENGTH {
                        return Err(DbError::BadData(format!(
                            "Each column id in {key}'s default columns must be text of 1 to {MAX_TABLE_COLUMN_ID_LENGTH} characters."
                        )));
                    }
                    if seen.insert(id_str.to_string()) {
                        target.push(Value::String(id_str.to_string()));
                    }
                }
            }
        }
        if !order_out.is_empty() || !hidden_out.is_empty() {
            cleaned.insert(
                key.clone(),
                json!({ "order": order_out, "hidden": hidden_out }),
            );
        }
    }
    if cleaned.is_empty() {
        data.insert("defaultTableColumns".to_string(), Value::Null);
    } else {
        data.insert("defaultTableColumns".to_string(), Value::Object(cleaned));
    }
    Ok(())
}

pub(super) fn apply_default_paging_ladder_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("defaultPagingLadder").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(arr) = raw.as_array() else {
        return Err(DbError::BadData(
            "The default ladder was not sent in a way OneUptime can read. Reload the page, then save again.".to_string(),
        ));
    };
    if arr.len() > MAX_PAGING_LADDER_DEFAULT_STEPS {
        return Err(DbError::BadData(format!(
            "A default ladder has at most {MAX_PAGING_LADDER_DEFAULT_STEPS} steps. Remove some, then save."
        )));
    }
    let mut normalized: Vec<(i64, usize, Map<String, Value>)> = Vec::new();
    let mut seen: HashSet<(String, i64)> = HashSet::new();
    for entry in arr {
        let Some(step) = entry.as_object() else {
            return Err(DbError::BadData(
                "Each step of the default ladder needs a way to reach people and a wait. Choose both, then save.".to_string(),
            ));
        };
        let Some(channel) = step
            .get("channel")
            .and_then(Value::as_str)
            .filter(|c| PAGING_LADDER_DEFAULT_CHANNELS.contains(c))
        else {
            return Err(DbError::BadData(
                "A step of the default ladder names a way to reach people that a default cannot use. Choose push, email, SMS, a phone call or another listed way, then save.".to_string(),
            ));
        };
        let Some(wait) = step.get("notifyAfterMinutes").and_then(|v| {
            let n = v.as_i64()?;
            (0..=MAX_PAGING_LADDER_WAIT_IN_MINUTES)
                .contains(&n)
                .then_some(n)
        }) else {
            return Err(DbError::BadData(
                "A step's wait must be a whole number of minutes from 0 to 1440 (a day). Choose another wait, then save.".to_string(),
            ));
        };
        let level = match step.get("pushNotificationLevel") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if matches!(s.as_str(), "Critical" | "Standard") => {
                Some(s.clone())
            }
            _ => {
                return Err(DbError::BadData(
                    "A push step must sound as a Critical alert or a Standard notification. Choose one, then save.".to_string(),
                ));
            }
        };
        let repeat = match step.get("repeatEveryMinutes") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let Some(n) = v.as_i64() else {
                    return Err(DbError::BadData(
                        "A push step repeats every 1, 2, 3, 5, 10, 15 or 30 minutes, or not at all. Choose one, then save.".to_string(),
                    ));
                };
                if n != 0 && !REPEAT_EVERY_MINUTES_OPTIONS.contains(&n) {
                    return Err(DbError::BadData(
                        "A push step repeats every 1, 2, 3, 5, 10, 15 or 30 minutes, or not at all. Choose one, then save.".to_string(),
                    ));
                }
                if channel != "Push" && n != 0 {
                    return Err(DbError::BadData(
                        "Only a push step can repeat until acknowledged. Turn repeating off for the other steps, then save.".to_string(),
                    ));
                }
                Some(n)
            }
        };

        if !seen.insert((channel.to_string(), wait)) {
            continue;
        }
        let mut clean_step = Map::new();
        clean_step.insert("channel".to_string(), Value::String(channel.to_string()));
        clean_step.insert("notifyAfterMinutes".to_string(), json!(wait));
        if channel == "Push" {
            if let Some(lv) = level {
                clean_step.insert("pushNotificationLevel".to_string(), Value::String(lv));
            }
            if let Some(rep) = repeat.filter(|&r| r > 0) {
                clean_step.insert("repeatEveryMinutes".to_string(), json!(rep));
            }
        }
        let ch_order = PAGING_LADDER_DEFAULT_CHANNELS
            .iter()
            .position(|&c| c == channel)
            .unwrap_or(usize::MAX);
        normalized.push((wait, ch_order, clean_step));
    }

    if normalized.is_empty() {
        data.insert("defaultPagingLadder".to_string(), Value::Null);
    } else {
        normalized.sort_by_key(|(wait, ch_order, _)| (*wait, *ch_order));
        let steps: Vec<Value> = normalized
            .into_iter()
            .map(|(_, _, step)| Value::Object(step))
            .collect();
        data.insert("defaultPagingLadder".to_string(), Value::Array(steps));
    }
    Ok(())
}

pub(super) fn apply_audit_log_retention_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("auditLogsRetentionInDays").cloned() else {
        return Ok(());
    };
    let refusal = format!(
        "Audit log retention must be a whole number of days from {AUDIT_LOG_MIN_RETENTION_DAYS} to {AUDIT_LOG_MAX_RETENTION_DAYS}."
    );
    let Some(days) = coerce_i64(&raw) else {
        return Err(DbError::BadData(refusal));
    };
    if !(AUDIT_LOG_MIN_RETENTION_DAYS..=AUDIT_LOG_MAX_RETENTION_DAYS).contains(&days) {
        return Err(DbError::BadData(refusal));
    }
    data.insert("auditLogsRetentionInDays".to_string(), json!(days));
    Ok(())
}

pub(super) fn apply_call_message_template_rules(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("callMessageTemplate").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(
            "A call message is text. Write it as text, or leave it empty.".to_string(),
        ));
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        data.insert("callMessageTemplate".to_string(), Value::Null);
        return Ok(());
    }
    if trimmed.chars().count() > CALL_MESSAGE_TEMPLATE_MAX_LENGTH {
        return Err(DbError::BadData(format!(
            "A call message holds up to {CALL_MESSAGE_TEMPLATE_MAX_LENGTH} characters. Make it shorter."
        )));
    }
    let mut rest = trimmed;
    while let Some(open) = rest.find("{{") {
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            break;
        };
        let var_name = after_open[..close].trim();
        if !var_name.is_empty() && !CALL_MESSAGE_VARIABLES.contains(&var_name) {
            let allowed: Vec<String> = CALL_MESSAGE_VARIABLES
                .iter()
                .map(|v| format!("{{{{{v}}}}}"))
                .collect();
            return Err(DbError::BadData(format!(
                "{{{{{var_name}}}}} is not something a call can say. A call message can say {}.",
                allowed.join(", ")
            )));
        }
        rest = &after_open[close + 2..];
    }
    data.insert(
        "callMessageTemplate".to_string(),
        Value::String(trimmed.to_string()),
    );
    Ok(())
}
