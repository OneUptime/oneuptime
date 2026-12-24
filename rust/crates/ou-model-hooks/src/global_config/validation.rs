//! Field, retention, Twilio/provider, telemetry budget, session length, and gateway URL
//! validation for `GlobalConfigHooks`.

use super::hooks::touches_any;
use super::*;
use crate::js;
use ou_config::EnvSource;
use ou_db_pg::{DbError, HookContext, InteractionProps, PgRow};
use ou_http_kit::ssrf::{classify_ip, is_forbidden_hostname, AddressTier};
use rand::Rng;
use serde_json::{Map, Value};
use std::net::IpAddr;
use url::Url;

pub(super) fn is_root_only_write_column(column: &str) -> bool {
    ROOT_ONLY_READ_COLUMNS.contains(&column) || ROOT_ONLY_EXTRA_WRITE_COLUMNS.contains(&column)
}

pub(super) fn check_no_root_only_writes(
    data: &PgRow,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    for key in data.keys() {
        if is_root_only_write_column(key) {
            return Err(DbError::NotAuthorized(format!(
                "GlobalConfig column '{key}' can only be written by the server."
            )));
        }
    }
    Ok(())
}

pub(super) fn parse_integer_value(column: &str, value: &Value) -> Result<i64, DbError> {
    match value {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64
                {
                    Ok(f as i64)
                } else {
                    Err(DbError::BadData(format!(
                        "{column} must be a whole number."
                    )))
                }
            } else {
                Err(DbError::BadData(format!(
                    "{column} must be a whole number."
                )))
            }
        }
        Value::String(s) => {
            let trimmed = js::trim(s);
            let rest = trimmed.strip_prefix('-').unwrap_or(trimmed);
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                trimmed
                    .parse::<i64>()
                    .map_err(|_| DbError::BadData(format!("{column} must be a whole number.")))
            } else {
                Err(DbError::BadData(format!(
                    "{column} must be a whole number."
                )))
            }
        }
        _ => Err(DbError::BadData(format!(
            "{column} must be a whole number."
        ))),
    }
}

pub(super) fn format_choices_list(choices: &[i64]) -> String {
    match choices {
        [] => String::new(),
        [only] => only.to_string(),
        [head @ .., last] => {
            let joined = head
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            format!("{joined} or {last}")
        }
    }
}

pub(super) fn is_empty_retention_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => {
            let trimmed = js::trim(s);
            trimmed.is_empty() || trimmed == "0"
        }
        Value::Number(n) => n.as_i64() == Some(0) || n.as_f64() == Some(0.0),
        _ => false,
    }
}

pub(super) fn validate_choice_log_retentions(data: &mut PgRow) -> Result<(), DbError> {
    for rule in CHOICE_LOG_RETENTION_RULES {
        let Some(raw) = data.get(rule.column).cloned() else {
            continue;
        };
        if is_empty_retention_value(&raw) {
            data.insert(rule.column.to_string(), Value::Null);
            continue;
        }
        let parsed = parse_integer_value(rule.column, &raw).ok();
        if let Some(days) = parsed.filter(|d| rule.choices.contains(d)) {
            data.insert(rule.column.to_string(), Value::from(days));
        } else {
            return Err(DbError::BadData(format!(
                "Pick how long {} are kept: {}\u{00A0}days, or leave it empty to keep every one.",
                rule.noun,
                format_choices_list(rule.choices)
            )));
        }
    }
    Ok(())
}

pub(super) fn assert_not_set_by_environment(
    data: &PgRow,
    props: &InteractionProps,
    is_billing_enabled: bool,
) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    // The variables as the process holds them, as Node read `process.env`. None of the four is
    // read from a `*_FILE` secret, so a secret file that cannot be read never hides them.
    let env = EnvSource::from_os_pairs(std::env::vars_os());

    if touches_any(data, TWILIO_ACCOUNT_COLUMNS)
        && env.get_non_empty("GLOBAL_TWILIO_ACCOUNT_SID").is_some()
    {
        return Err(DbError::BadData(
            "This server's Twilio account is set by environment variables (GLOBAL_TWILIO_ACCOUNT_SID and the other GLOBAL_TWILIO_ variables), so it cannot be changed in the Admin Dashboard. Change those variables - twilio in the Helm chart's values, or config.env with Docker Compose - and restart OneUptime.".to_string(),
        ));
    }
    if data.contains_key("twilioCallVoice")
        && env.get_non_empty("GLOBAL_TWILIO_CALL_VOICE").is_some()
    {
        return Err(DbError::BadData(
            "This server's call voice is set by the GLOBAL_TWILIO_CALL_VOICE environment variable, so it cannot be changed in the Admin Dashboard. Change it - twilio.callVoice in the Helm chart's values, or config.env with Docker Compose - and restart OneUptime.".to_string(),
        ));
    }
    // On a server that bills its projects the variable is never the switch
    // (`readLetProjectsChooseCallVoice`): a write of it is the write's own to answer.
    if data.contains_key("letProjectsChooseCallVoice")
        && !is_billing_enabled
        && env
            .get_non_empty("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE")
            .is_some()
    {
        return Err(DbError::BadData(
            "Whether projects choose their call voice is set by the GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE environment variable on this server, so it cannot be changed in the Admin Dashboard. Change it - twilio.letProjectsChooseCallVoice in the Helm chart's values, or config.env with Docker Compose - and restart OneUptime.".to_string(),
        ));
    }
    if touches_any(data, EMAIL_SETTINGS_COLUMNS)
        && env.get_non_empty("GLOBAL_EMAIL_SERVER_TYPE").is_some()
    {
        return Err(DbError::BadData(
            "This server's email settings are set by environment variables (GLOBAL_EMAIL_SERVER_TYPE and the other GLOBAL_EMAIL_ variables), so they cannot be changed in the Admin Dashboard. Change those variables - email in the Helm chart's values, or config.env with Docker Compose - and restart OneUptime.".to_string(),
        ));
    }
    Ok(())
}

/// `count` ASCII digits taken from the start of `chars`.
fn take_digits(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, count: usize) -> bool {
    (0..count).all(|_| chars.next_if(char::is_ascii_digit).is_some())
}

/// Whether `value` (trimmed) reads as `Phone` reads a number grouped three, three and four
/// (ITU-T E.123: `^[+]?[(]?[0-9]{3}[)]?[-\s.]?[0-9]{3}[-\s.]?[0-9]{4,7}$`).
fn is_grouped_phone(value: &str) -> bool {
    let mut chars = value.chars().peekable();
    let separator = |c: &char| *c == '-' || *c == '.' || js::is_space(*c);
    chars.next_if_eq(&'+');
    chars.next_if_eq(&'(');
    if !take_digits(&mut chars, 3) {
        return false;
    }
    chars.next_if_eq(&')');
    chars.next_if(separator);
    if !take_digits(&mut chars, 3) {
        return false;
    }
    chars.next_if(separator);
    let rest: Vec<char> = chars.collect();
    (4..=7).contains(&rest.len()) && rest.iter().all(char::is_ascii_digit)
}

/// Whether `entry` is a phone number as `Phone` takes one: grouped as E.123 writes it, or, once
/// the spaces, brackets, dots and dashes of a number of at most 30 characters are gone, eight to
/// fifteen digits after an optional `+`.
pub(super) fn is_phone_number(entry: &str) -> bool {
    let value = js::trim(entry);
    if is_grouped_phone(value) {
        return true;
    }
    if js::length(value) > MAX_PHONE_LENGTH {
        return false;
    }
    let digits: String = value
        .chars()
        .filter(|c| !(js::is_space(*c) || matches!(c, '(' | ')' | '.' | '-')))
        .collect();
    let digits = digits.strip_prefix('+').unwrap_or(&digits);
    (8..=15).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

/// The server's SMS numbers, refused when they are typed rather than when an alert goes out
/// (`TwilioPhoneNumbers.assertListIsValid` with "Twilio SMS Phone Numbers"): each entry between
/// commas, semicolons or lines is a phone number.
pub(super) fn validate_twilio_sms_numbers(data: &PgRow) -> Result<(), DbError> {
    const TITLE: &str = "Twilio SMS Phone Numbers";
    let Some(raw) = data.get("twilioSmsPhoneNumbers").filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(format!(
            "{TITLE} must be phone numbers separated by commas."
        )));
    };
    match sms_number_entries(text).into_iter().find(|entry| !is_phone_number(entry)) {
        Some(entry) => Err(DbError::BadData(format!(
            "{TITLE}: \"{}\" is not a phone number. Write each number with its country code and separate them with commas, like {PHONE_NUMBER_LIST_EXAMPLE}.",
            js::refused_value(entry)
        ))),
        None => Ok(()),
    }
}

/// The columns of the account's use and its numbers (`TWILIO_USE_AND_NUMBERS_KEYS`).
const TWILIO_USE_AND_NUMBER_COLUMNS: [&str; 3] = [
    "twilioUsedFor",
    "twilioPrimaryPhoneNumber",
    "twilioSmsPhoneNumbers",
];

/// `String(value)` of a column, or empty for none (`value ? String(value) : ""`).
pub(super) fn js_text_of(value: &Value) -> String {
    if js::is_falsy(Some(value)) {
        String::new()
    } else {
        js::to_string(value)
    }
}

/// A column of the account's use and numbers as a change of it is compared
/// (`TwilioConfigWrite.getComparableValue`): the use it stands for, the entries of a list of
/// numbers, a number as written.
pub(super) fn twilio_comparable(column: &str, value: Option<&Value>) -> String {
    let value = value.unwrap_or(&Value::Null);
    match column {
        "twilioUsedFor" => twilio_use_of(value).to_string(),
        "twilioSmsPhoneNumbers" => value
            .as_str()
            .map(|text| sms_number_entries(text).join(","))
            .unwrap_or_default(),
        _ => js::trim(&js_text_of(value)).to_string(),
    }
}

/// The use a column holds, or every use for none (`TwilioConfigUses.getUse`).
fn twilio_use_of(value: &Value) -> &str {
    value
        .as_str()
        .filter(|use_| TWILIO_CONFIG_USES.contains(use_))
        .unwrap_or("Calls and SMS")
}

/// The entries of a list of numbers, without the empty ones (`getListEntries`).
fn sms_number_entries(text: &str) -> Vec<&str> {
    text.split(separates_phone_numbers)
        .map(js::trim)
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// What an update of the account's use or numbers leaves it without, when it changes any of
/// them (`TwilioConfigWrite.getUpdateError`): a number to make calls from unless it is used for
/// SMS only, SMS numbers when it is. An update that changes none of them is let through.
pub(super) fn twilio_update_error(stored: &PgRow, written: &PgRow) -> Option<String> {
    let changes = TWILIO_USE_AND_NUMBER_COLUMNS.iter().any(|column| {
        written.contains_key(*column)
            && twilio_comparable(column, written.get(*column))
                != twilio_comparable(column, stored.get(*column))
    });
    if !changes {
        return None;
    }
    let mut as_written = stored.clone();
    as_written.extend(written.clone());
    twilio_missing_number_error(&as_written)
}

/// The number an account needs for what it is used for and does not have
/// (`TwilioConfigWrite.getMissingNumberError`).
pub(super) fn twilio_missing_number_error(config: &PgRow) -> Option<String> {
    let use_ = twilio_use_of(config.get("twilioUsedFor").unwrap_or(&Value::Null));
    if use_ == "SMS only" {
        let has_sms = config
            .get("twilioSmsPhoneNumbers")
            .and_then(Value::as_str)
            .is_some_and(|text| !sms_number_entries(text).is_empty());
        return (!has_sms).then(|| {
            "A Twilio config used for SMS only needs at least one number in Twilio SMS Phone Numbers: every SMS goes out from one of them.".to_string()
        });
    }
    let has_primary = config
        .get("twilioPrimaryPhoneNumber")
        .is_some_and(|number| !js::trim(&js_text_of(number)).is_empty());
    let use_words = if use_ == "Calls only" {
        "calls only"
    } else {
        "calls and SMS"
    };
    (!has_primary).then(|| {
        format!(
            "A Twilio config used for {use_words} needs a Twilio Primary Phone Number: calls go out from it."
        )
    })
}

/// Why `value` is refused as a choice of `title` among `choices`, as Node refuses one: a text
/// is repeated, as far as a refusal repeats one; anything else is not text.
fn choice_refusal(title_and_choices: &str, value: &Value) -> String {
    match value.as_str() {
        Some(text) => format!("{title_and_choices}, not \"{}\".", js::refused_value(text)),
        None => format!("{title_and_choices}."),
    }
}

/// Who sends a project's messages: one of the providers, exactly as the list writes it
/// (`CallAndSmsProviderTypes.getProviderTypeError` with no channel).
pub(super) fn check_project_provider(written: Option<&Value>) -> Result<(), DbError> {
    let Some(written) = written.filter(|provider| !provider.is_null()) else {
        return Ok(());
    };
    let names = PROVIDER_TYPES.iter().map(|(name, ..)| *name);
    if written
        .as_str()
        .is_some_and(|written| names.clone().any(|name| name == written))
    {
        return Ok(());
    }
    let choices: Vec<String> = names.map(|name| format!("\"{name}\"")).collect();
    let choices = format!("Provider Type must be one of {}", choices.join(", "));
    Err(DbError::BadData(choice_refusal(&choices, written)))
}

/// Why a channel's provider is refused (`CallAndSmsProviderTypes.getProviderTypeError`): one of
/// the providers that send on its channel, exactly as the list writes it.
pub(super) fn provider_type_error(
    value: &Value,
    title: &str,
    channel: ProviderChannel,
) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let allowed: Vec<&str> = PROVIDER_TYPES
        .iter()
        .filter(|(_, sms, call)| match channel {
            ProviderChannel::Sms => *sms,
            ProviderChannel::Call => *call,
        })
        .map(|(name, _, _)| *name)
        .collect();
    let text = value.as_str();
    if text.is_some_and(|text| allowed.contains(&text)) {
        return None;
    }
    let choices: Vec<String> = allowed.iter().map(|name| format!("\"{name}\"")).collect();
    let choices = choices.join(", ");
    if let Some(known) = text.filter(|text| PROVIDER_TYPES.iter().any(|(name, ..)| name == text)) {
        let word = match channel {
            ProviderChannel::Sms => "SMS",
            ProviderChannel::Call => "voice calls",
        };
        return Some(format!(
            "{title}: \"{known}\" does not support {word}. Choose one of: {choices}."
        ));
    }
    Some(choice_refusal(
        &format!("{title} must be one of {choices}"),
        value,
    ))
}

/// What the account is used for: one of the uses, as written (`TwilioConfigUses.getUseError`).
pub(super) fn check_twilio_use(written: Option<&Value>) -> Result<(), DbError> {
    let is_a_use = |use_: &Value| {
        use_.as_str()
            .is_some_and(|use_| TWILIO_CONFIG_USES.contains(&use_))
    };
    match written.filter(|use_| !use_.is_null()) {
        Some(use_) if !is_a_use(use_) => {
            let choices = r#"Used For must be "Calls and SMS", "SMS only" or "Calls only""#;
            Err(DbError::BadData(choice_refusal(choices, use_)))
        }
        _ => Ok(()),
    }
}

/// The voice: one from the list, around which spaces are let go, or none for the account's
/// default voice (`getCallVoiceError`, `toStoredCallVoice`).
pub(super) fn settle_call_voice(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("twilioCallVoice") else {
        return Ok(());
    };
    let named = raw.as_str().map(js::trim);
    if named.is_some_and(|name| !name.is_empty() && !CALL_VOICE_VALUES.contains(&name))
        || !(raw.is_null() || raw.is_string())
    {
        return Err(DbError::BadData(format!(
            "The call voice \"{}\" is not one OneUptime offers. Choose one of {}, or leave it empty for your Twilio account's default voice.",
            js::slice(&js::to_string(raw), 100),
            CALL_VOICE_VALUES.join(", ")
        )));
    }
    let stored = named.filter(|name| !name.is_empty()).map(str::to_string);
    data.insert(
        "twilioCallVoice".to_string(),
        stored.map_or(Value::Null, Value::String),
    );
    Ok(())
}

pub(super) fn validate_twilio_and_provider_settings(
    data: &mut PgRow,
    is_billing_enabled: bool,
) -> Result<(), DbError> {
    validate_twilio_sms_numbers(data)?;
    check_twilio_use(data.get("twilioUsedFor"))?;
    settle_call_voice(data)?;

    if is_billing_enabled && data.get("letProjectsChooseCallVoice") == Some(&Value::Bool(true)) {
        return Err(DbError::BadData(
            PROJECT_CALL_VOICES_NOT_ON_CLOUD_MESSAGE.to_string(),
        ));
    }

    if is_billing_enabled
        && data.get("allowUnverifiedAdminPhoneNotifications") == Some(&Value::Bool(true))
    {
        return Err(DbError::BadData(
            ADMIN_UNVERIFIED_PHONE_NOT_ON_CLOUD_MESSAGE.to_string(),
        ));
    }

    // What the server sends through: Twilio or its own gateway, as written
    // (`CallAndSmsProviders.getProviderError`); none is Twilio.
    match data.get("callAndSmsProvider") {
        Some(Value::Null) => {
            data.insert(
                "callAndSmsProvider".to_string(),
                Value::String("Twilio".to_string()),
            );
        }
        Some(raw)
            if !raw
                .as_str()
                .is_some_and(|p| CALL_AND_SMS_PROVIDERS.contains(&p)) =>
        {
            let choices = r#"Send SMS and Calls Through must be "Twilio" or "Gateway""#;
            return Err(DbError::BadData(choice_refusal(choices, raw)));
        }
        _ => {}
    }

    // Each channel's own provider (`assertIndependentSmsAndCallProvidersValid`).
    for (column, title, channel) in [
        ("smsProvider", "SMS Provider", ProviderChannel::Sms),
        ("callProvider", "Call Provider", ProviderChannel::Call),
    ] {
        if let Some(error) = data
            .get(column)
            .and_then(|raw| provider_type_error(raw, title, channel))
        {
            return Err(DbError::BadData(error));
        }
    }

    // How Amazon SES is signed in to, as written; empty is none, and the server's IAM role
    // keeps no access key (`applyAmazonSesAuthenticationRules`).
    match data.get("amazonSesAuthenticationType") {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) if text.is_empty() => {
            data.insert("amazonSesAuthenticationType".to_string(), Value::Null);
        }
        Some(Value::String(text)) if text == "Server IAM Role" => {
            data.insert("amazonSesAccessKeyId".to_string(), Value::Null);
            data.insert("amazonSesSecretAccessKey".to_string(), Value::Null);
        }
        Some(Value::String(text)) if text == "Access Key" => {}
        Some(_) => {
            return Err(DbError::BadData(
                "Amazon SES's Authentication Type must be \"Access Key\" or \"Server IAM Role\"."
                    .to_string(),
            ));
        }
    }

    Ok(())
}

/// What a telemetry ingestion budget column holds (`TelemetryIngestionBudgetValueKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BudgetValueKind {
    DailyBudget,
    RateLimit,
}

/// The budgets of each signal, as Node lists them (`TELEMETRY_INGESTION_BUDGET_SIGNALS`): its words,
/// its daily budget's column and its rate limit's.
const BUDGET_SIGNALS: [(&str, &str, &str); 5] = [
    (
        "logs",
        "logsDailyIngestionBudgetInGB",
        "logsIngestionRateLimitInMBPerSecond",
    ),
    (
        "traces",
        "tracesDailyIngestionBudgetInGB",
        "tracesIngestionRateLimitInMBPerSecond",
    ),
    (
        "metrics",
        "metricsDailyIngestionBudgetInGB",
        "metricsIngestionRateLimitInMBPerSecond",
    ),
    (
        "profiles",
        "profilesDailyIngestionBudgetInGB",
        "profilesIngestionRateLimitInMBPerSecond",
    ),
    (
        "security events",
        "securityEventsDailyIngestionBudgetInGB",
        "securityEventsIngestionRateLimitInMBPerSecond",
    ),
];

/// Why a budget value is refused (`getTelemetryIngestionBudgetValueProblem`, never allowing 0 on
/// the server's own): a number of GB a day or MB a second, more than 0, at most 1,000,000, and at
/// least a byte. Empty is no limit.
pub(super) fn budget_value_problem(value: &Value, kind: BudgetValueKind) -> Option<String> {
    let (what, unit) = match kind {
        BudgetValueKind::DailyBudget => ("A daily budget", "GB per day"),
        BudgetValueKind::RateLimit => ("A rate limit", "MB per second"),
    };
    let number = match value {
        Value::Null => return None,
        Value::String(text) if text.is_empty() => return None,
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) if !js::trim(text).is_empty() => js::string_to_number(text),
        _ => f64::NAN,
    };
    if !number.is_finite() {
        return Some(format!("{what} must be a number of {unit}."));
    }
    if number <= 0.0 {
        return Some(format!(
            "{what} must be more than 0\u{a0}{unit}. Leave it empty for no limit."
        ));
    }
    if number > MAX_TELEMETRY_BUDGET_VALUE {
        return Some(format!("{what} can be at most 1,000,000\u{a0}{unit}."));
    }
    let bytes_per_unit = match kind {
        BudgetValueKind::DailyBudget => 1024.0 * 1024.0 * 1024.0,
        BudgetValueKind::RateLimit => 1024.0 * 1024.0,
    };
    if (number * bytes_per_unit).floor() < 1.0 {
        return Some(format!("{what} must be at least one byte."));
    }
    None
}

/// A budget value that passed, as it is stored (`normalizeTelemetryIngestionBudgetValue`).
fn stored_budget_value(value: &Value) -> Value {
    match value {
        Value::String(text) if text.is_empty() => Value::Null,
        Value::String(text) => js::number_value(js::string_to_number(text)),
        other => other.clone(),
    }
}

/// `"HH:MM"` of a reset time, on the 24-hour clock with or without its leading zero
/// (`/^([01]?\d|2[0-3]):([0-5]\d)$/`), as it is shown: `9:30` is `09:30`.
fn reset_time_of(value: &Value) -> Option<String> {
    let (hour, minute) = js::trim(value.as_str()?).split_once(':')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits(hour) || !digits(minute) || hour.len() > 2 || minute.len() != 2 {
        return None;
    }
    let (hour, minute): (u8, u8) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour <= 23 && minute <= 59).then(|| format!("{hour:02}:{minute:02}"))
}

/// The IANA database's name of a time zone written in any case, as `moment.tz.zone` finds it.
/// The name is stored as the database writes it: every reader of the setting finds the zone by
/// that name exactly (Node stored what was typed, which its own readers found in any case).
fn known_time_zone(name: &str) -> Option<&'static str> {
    ou_tz::TZ_VARIANTS
        .iter()
        .map(|zone| zone.name())
        .find(|zone| zone.eq_ignore_ascii_case(name))
}

/// The telemetry ingestion budgets of the server or of an ingestion key
/// (`applyBudgetColumnRules`): each total and each signal's budget and rate limit refused in
/// Node's words when it is no limit OneUptime can hold, and stored as a number.
pub(crate) fn settle_ingestion_budgets(data: &mut PgRow) -> Result<(), DbError> {
    let mut columns = vec![
        (
            "totalDailyIngestionBudgetInGB",
            BudgetValueKind::DailyBudget,
            "Total daily budget".to_string(),
        ),
        (
            "totalIngestionRateLimitInMBPerSecond",
            BudgetValueKind::RateLimit,
            "Total rate limit".to_string(),
        ),
    ];
    for (words, daily, rate) in BUDGET_SIGNALS {
        let mut capitalized = words.to_string();
        capitalized[..1].make_ascii_uppercase();
        columns.push((
            daily,
            BudgetValueKind::DailyBudget,
            format!("{capitalized} daily budget"),
        ));
        columns.push((
            rate,
            BudgetValueKind::RateLimit,
            format!("{capitalized} rate limit"),
        ));
    }
    for (column, kind, label) in columns {
        let Some(value) = data.get(column).cloned() else {
            continue;
        };
        if let Some(problem) = budget_value_problem(&value, kind) {
            return Err(DbError::BadData(format!("{label} is invalid. {problem}")));
        }
        data.insert(column.to_string(), stored_budget_value(&value));
    }
    Ok(())
}

/// The server's telemetry ingestion budgets (`applyTelemetryIngestionBudgetRules`): the limits,
/// then the warning threshold, the reset time and its zone (`applyInstanceSettingRules`).
pub(super) fn validate_global_telemetry_budgets(data: &mut PgRow) -> Result<(), DbError> {
    settle_ingestion_budgets(data)?;
    let is_empty = |value: &Value| value.is_null() || value.as_str() == Some("");
    if let Some(value) = data.get("telemetryIngestionBudgetWarningPercent").cloned() {
        let percent = match &value {
            Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
            Value::String(text) if !js::trim(text).is_empty() => js::string_to_number(text),
            _ => f64::NAN,
        };
        if !is_empty(&value) && !(percent.fract() == 0.0 && (1.0..=99.0).contains(&percent)) {
            return Err(DbError::BadData(
                "The warning threshold must be a whole percent from 1 to 99.".to_string(),
            ));
        }
        let stored = if is_empty(&value) {
            Value::Null
        } else {
            js::number_value(percent)
        };
        data.insert("telemetryIngestionBudgetWarningPercent".to_string(), stored);
    }
    if let Some(value) = data.get("telemetryIngestionBudgetResetTime").cloned() {
        let stored = match reset_time_of(&value) {
            _ if is_empty(&value) => Value::Null,
            Some(time) => Value::String(time),
            None => {
                return Err(DbError::BadData(
                    "The reset time must be a time of day on the 24-hour clock, written HH:MM, for example 00:00 or 18:30.".to_string(),
                ));
            }
        };
        data.insert("telemetryIngestionBudgetResetTime".to_string(), stored);
    }
    if let Some(value) = data.get("telemetryIngestionBudgetResetTimezone").cloned() {
        let zone = value.as_str().map(js::trim).and_then(known_time_zone);
        let stored = match zone {
            _ if is_empty(&value) => Value::Null,
            Some(zone) => Value::String(zone.to_string()),
            _ => {
                return Err(DbError::BadData(
                    "The reset time zone must be an IANA time zone, for example UTC, Europe/Berlin or America/New_York.".to_string(),
                ));
            }
        };
        data.insert("telemetryIngestionBudgetResetTimezone".to_string(), stored);
    }
    Ok(())
}

pub(super) fn generate_gateway_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill(&mut bytes);
    hex::encode(bytes)
}

fn non_empty_str_field(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(js::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(super) fn validate_telegram_secret(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("telegramWebhookSecretToken").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(
            "telegramWebhookSecretToken must be a string.".to_string(),
        ));
    };
    let trimmed = js::trim(text);
    if trimmed.is_empty() {
        data.insert(
            "telegramWebhookSecretToken".to_string(),
            Value::String(String::new()),
        );
        return Ok(());
    }
    let len = trimmed.len();
    let valid_chars = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !(MIN_TELEGRAM_SECRET_LEN..=MAX_TELEGRAM_SECRET_LEN).contains(&len) || !valid_chars {
        return Err(DbError::BadData(format!(
            "Telegram webhook secret token must be between {MIN_TELEGRAM_SECRET_LEN} and {MAX_TELEGRAM_SECRET_LEN} characters and contain only letters, numbers, underscores, and hyphens."
        )));
    }
    data.insert(
        "telegramWebhookSecretToken".to_string(),
        Value::String(trimmed.to_string()),
    );
    Ok(())
}

pub(super) fn validate_percentage(column: &str, value: &Value) -> Result<i64, DbError> {
    let pct = parse_integer_value(column, value)?;
    if !(1..=100).contains(&pct) {
        return Err(DbError::BadData(format!(
            "{column} must be a whole number between 1 and 100."
        )));
    }
    Ok(pct)
}

pub(super) fn session_length_setting_problem(
    column: &str,
    value: Option<&Value>,
) -> Option<&'static str> {
    let val = value?;
    if val.is_null() {
        return None;
    }
    if column == "useSeparateSsoSessionLengths" {
        return (!val.is_boolean()).then_some(SEPARATE_SSO_SESSION_LENGTHS_PROBLEM);
    }
    let (min, max, problem) = match column {
        "sessionLengthInMinutes" | "ssoSessionLengthInMinutes" => (
            MIN_SESSION_MINUTES,
            MAX_SESSION_MINUTES,
            SESSION_LENGTH_PROBLEM,
        ),
        "sessionIdleTimeoutInMinutes" | "ssoSessionIdleTimeoutInMinutes" => (
            MIN_SESSION_MINUTES,
            MAX_SESSION_IDLE_MINUTES,
            SESSION_IDLE_TIMEOUT_PROBLEM,
        ),
        _ => return None,
    };
    // Match `ou_auth::session_length::session_length_setting_problem` / JS
    // `typeof value === "number" && Number.isInteger(value)`: reject strings,
    // booleans, fractional floats, and out-of-range integers.
    let n = val.as_i64().or_else(|| {
        val.as_f64()
            .filter(|f| {
                f.is_finite() && f.fract() == 0.0 && *f >= i64::MIN as f64 && *f <= i64::MAX as f64
            })
            .map(|f| f as i64)
    });
    match n {
        Some(v) if (min..=max).contains(&v) => None,
        _ => Some(problem),
    }
}

pub(super) fn validate_session_lengths(data: &PgRow) -> Result<(), DbError> {
    for col in SESSION_LENGTH_COLUMNS {
        if let Some(problem) = session_length_setting_problem(col, data.get(*col)) {
            return Err(DbError::BadData(problem.to_string()));
        }
    }
    Ok(())
}

pub(super) fn validate_gateway_url(data: &mut PgRow) -> Result<(), DbError> {
    let Some(raw) = data.get("callAndSmsGatewayUrl").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        return Err(DbError::BadData(
            "callAndSmsGatewayUrl must be a valid http or https URL.".to_string(),
        ));
    };
    let trimmed = js::trim(text);
    if trimmed.is_empty() {
        data.insert("callAndSmsGatewayUrl".to_string(), Value::Null);
        return Ok(());
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        DbError::BadData("callAndSmsGatewayUrl must be a valid http or https URL.".to_string())
    })?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(DbError::BadData(
            "callAndSmsGatewayUrl must use http or https.".to_string(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(DbError::BadData(
            "callAndSmsGatewayUrl must not include credentials.".to_string(),
        ));
    }
    let Some(host) = parsed.host_str().filter(|h| !h.is_empty()) else {
        return Err(DbError::BadData(
            "callAndSmsGatewayUrl must include a host.".to_string(),
        ));
    };
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if is_forbidden_hostname(bare_host) {
        return Err(DbError::BadData(format!(
            "callAndSmsGatewayUrl points to a forbidden host '{bare_host}'."
        )));
    }
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        if classify_ip(ip) == AddressTier::Forbidden {
            return Err(DbError::BadData(format!(
                "callAndSmsGatewayUrl points to a forbidden IP address '{bare_host}'."
            )));
        }
    }
    data.insert(
        "callAndSmsGatewayUrl".to_string(),
        Value::String(trimmed.to_string()),
    );
    Ok(())
}

pub(super) fn validate_retention_pair(
    data: &mut PgRow,
    existing: Option<&PgRow>,
    default_col: &str,
    max_col: &str,
    max_upper: Option<i64>,
    allowed_choices: Option<&[i64]>,
) -> Result<(), DbError> {
    let default_supplied = data.contains_key(default_col);
    let max_supplied = data.contains_key(max_col);

    let parse_side = |data: &mut PgRow, col: &str| -> Result<Option<i64>, DbError> {
        let Some(v) = data.get(col).cloned() else {
            return Ok(existing
                .and_then(|row| row.get(col))
                .and_then(Value::as_i64));
        };
        if allowed_choices.is_some() && is_empty_retention_value(&v) {
            data.insert(col.to_string(), Value::Null);
            return Ok(None);
        }
        if v.is_null() {
            return Ok(None);
        }
        let n = parse_integer_value(col, &v)?;
        if let Some(choices) = allowed_choices {
            if !choices.contains(&n) {
                return Err(DbError::BadData(format!(
                    "{col} must be one of {} days, or empty (0) for no limit.",
                    format_choices_list(choices)
                )));
            }
            data.insert(col.to_string(), Value::from(n));
            return Ok(Some(n));
        }
        if n < 1 || max_upper.is_some_and(|u| n > u) {
            return Err(DbError::BadData(match max_upper {
                Some(u) => format!("{col} must be a whole number between 1 and {u}."),
                None => format!("{col} must be a positive whole number."),
            }));
        }
        Ok(Some(n))
    };

    let parsed_default = parse_side(data, default_col)?;
    let parsed_max = parse_side(data, max_col)?;

    if let (Some(def), Some(max)) = (parsed_default, parsed_max) {
        if def > max {
            if max_supplied && !default_supplied {
                // Lowering max clamps the stored default down to max, matching Node.
                data.insert(default_col.to_string(), Value::from(max));
            } else {
                return Err(DbError::BadData(format!(
                    "{default_col} ({def}) cannot exceed {max_col} ({max})."
                )));
            }
        }
    }
    Ok(())
}

pub(super) async fn validate_config_write(
    ctx: HookContext<'_>,
    data: &mut PgRow,
    props: &InteractionProps,
    existing_query: Option<&Map<String, Value>>,
) -> Result<(), DbError> {
    assert_not_set_by_environment(data, props, ctx.service.rbac().is_billing_enabled)?;
    validate_telegram_secret(data)?;
    validate_session_lengths(data)?;
    validate_gateway_url(data)?;
    validate_choice_log_retentions(data)?;
    validate_twilio_and_provider_settings(data, ctx.service.rbac().is_billing_enabled)?;
    validate_global_telemetry_budgets(data)?;

    if let Some(raw_secret) = data.get("callAndSmsGatewaySecret").cloned() {
        if !raw_secret.is_null() {
            let Some(text) = raw_secret.as_str() else {
                return Err(DbError::BadData(
                    "Gateway Signing Secret must be text.".to_string(),
                ));
            };
            let trimmed = js::trim(text);
            if trimmed.is_empty() {
                data.insert("callAndSmsGatewaySecret".to_string(), Value::Null);
            } else {
                data.insert(
                    "callAndSmsGatewaySecret".to_string(),
                    Value::String(trimmed.to_string()),
                );
            }
        }
    }

    for col in POSITIVE_RETENTION_COLUMNS {
        if let Some(val) = data.get(*col).filter(|v| !v.is_null()) {
            let days = parse_integer_value(col, val)?;
            if days < 1 {
                return Err(DbError::BadData(format!(
                    "{col} must be a positive whole number."
                )));
            }
        }
    }

    if let Some(val) = data
        .get("clickhouseCapacityNotificationThresholdPercent")
        .filter(|v| !v.is_null())
    {
        let _ = validate_percentage("clickhouseCapacityNotificationThresholdPercent", val)?;
    }

    let touches_pruning = data.contains_key("clickhouseDataPruningThresholdPercent")
        || data.contains_key("clickhouseDataPruningTargetPercent");
    let touches_retention_pairs = data.contains_key("defaultTelemetryRetentionInDays")
        || data.contains_key("maxTelemetryRetentionInDays")
        || data.contains_key("defaultIncidentRetentionInDays")
        || data.contains_key("maxIncidentRetentionInDays")
        || data.contains_key("defaultAlertRetentionInDays")
        || data.contains_key("maxAlertRetentionInDays");
    let touches_gateway = data.contains_key("callAndSmsProvider")
        || data.contains_key("callAndSmsGatewayUrl")
        || data.contains_key("callAndSmsGatewaySecret");
    // A write of the account's use or its numbers (`TwilioConfigWrite.getWrittenKeys`).
    let touches_twilio_numbers = touches_any(data, &TWILIO_USE_AND_NUMBER_COLUMNS);

    let needs_existing =
        touches_pruning || touches_retention_pairs || touches_gateway || touches_twilio_numbers;

    let existing = if let (true, Some(query)) = (needs_existing, existing_query) {
        let select = Map::from_iter([
            (
                "clickhouseDataPruningThresholdPercent".to_string(),
                Value::Bool(true),
            ),
            (
                "clickhouseDataPruningTargetPercent".to_string(),
                Value::Bool(true),
            ),
            (
                "defaultTelemetryRetentionInDays".to_string(),
                Value::Bool(true),
            ),
            ("maxTelemetryRetentionInDays".to_string(), Value::Bool(true)),
            (
                "defaultIncidentRetentionInDays".to_string(),
                Value::Bool(true),
            ),
            ("maxIncidentRetentionInDays".to_string(), Value::Bool(true)),
            ("defaultAlertRetentionInDays".to_string(), Value::Bool(true)),
            ("maxAlertRetentionInDays".to_string(), Value::Bool(true)),
            ("callAndSmsProvider".to_string(), Value::Bool(true)),
            ("callAndSmsGatewayUrl".to_string(), Value::Bool(true)),
            ("callAndSmsGatewaySecret".to_string(), Value::Bool(true)),
            ("twilioAccountSID".to_string(), Value::Bool(true)),
            ("twilioUsedFor".to_string(), Value::Bool(true)),
            ("twilioPrimaryPhoneNumber".to_string(), Value::Bool(true)),
            ("twilioSmsPhoneNumbers".to_string(), Value::Bool(true)),
        ]);
        let found = ctx
            .service
            .find_by(
                ctx.table,
                query.clone(),
                Some(&select),
                None,
                0,
                1,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?;
        found.rows.into_iter().next()
    } else {
        None
    };

    if touches_gateway {
        let eff_provider = if data.contains_key("callAndSmsProvider") {
            non_empty_str_field(data, "callAndSmsProvider")
        } else {
            existing
                .as_ref()
                .and_then(|r| non_empty_str_field(r, "callAndSmsProvider"))
        };
        let eff_url = if data.contains_key("callAndSmsGatewayUrl") {
            non_empty_str_field(data, "callAndSmsGatewayUrl")
        } else {
            existing
                .as_ref()
                .and_then(|r| non_empty_str_field(r, "callAndSmsGatewayUrl"))
        };
        let eff_secret = if data.contains_key("callAndSmsGatewaySecret") {
            non_empty_str_field(data, "callAndSmsGatewaySecret")
        } else {
            existing
                .as_ref()
                .and_then(|r| non_empty_str_field(r, "callAndSmsGatewaySecret"))
        };
        if eff_provider.as_deref() == Some("Gateway") && eff_url.is_none() {
            return Err(DbError::BadData(
                "To send SMS and calls through your own gateway, add its Gateway URL.".to_string(),
            ));
        }
        if eff_url.is_some() && eff_secret.is_none() {
            data.insert(
                "callAndSmsGatewaySecret".to_string(),
                Value::String(generate_gateway_secret()),
            );
        }
    }

    if touches_twilio_numbers && existing_query.is_some() {
        let stored = existing.clone().unwrap_or_default();
        // No account: nothing goes through it, whatever its numbers.
        let account_sid = match data.get("twilioAccountSID") {
            Some(written) => written.clone(),
            None => stored
                .get("twilioAccountSID")
                .cloned()
                .unwrap_or(Value::Null),
        };
        if !js::trim(&js_text_of(&account_sid)).is_empty() {
            if let Some(error) = twilio_update_error(&stored, data) {
                return Err(DbError::BadData(error));
            }
        }
    }

    if touches_pruning {
        let threshold = match data.get("clickhouseDataPruningThresholdPercent") {
            Some(v) if !v.is_null() => {
                validate_percentage("clickhouseDataPruningThresholdPercent", v)?
            }
            _ => existing
                .as_ref()
                .and_then(|r| r.get("clickhouseDataPruningThresholdPercent"))
                .and_then(Value::as_i64)
                .unwrap_or(DEFAULT_CLICKHOUSE_PRUNING_THRESHOLD),
        };
        let target = match data.get("clickhouseDataPruningTargetPercent") {
            Some(v) if !v.is_null() => {
                validate_percentage("clickhouseDataPruningTargetPercent", v)?
            }
            _ => existing
                .as_ref()
                .and_then(|r| r.get("clickhouseDataPruningTargetPercent"))
                .and_then(Value::as_i64)
                .unwrap_or(DEFAULT_CLICKHOUSE_PRUNING_TARGET),
        };
        if target >= threshold {
            return Err(DbError::BadData(
                "clickhouseDataPruningTargetPercent must be less than clickhouseDataPruningThresholdPercent."
                    .to_string(),
            ));
        }
    }

    if touches_retention_pairs {
        validate_retention_pair(
            data,
            existing.as_ref(),
            "defaultTelemetryRetentionInDays",
            "maxTelemetryRetentionInDays",
            Some(MAX_TELEMETRY_RETENTION_DAYS),
            None,
        )?;
        validate_retention_pair(
            data,
            existing.as_ref(),
            "defaultIncidentRetentionInDays",
            "maxIncidentRetentionInDays",
            None,
            Some(RESOLVED_RECORD_RETENTION_CHOICES),
        )?;
        validate_retention_pair(
            data,
            existing.as_ref(),
            "defaultAlertRetentionInDays",
            "maxAlertRetentionInDays",
            None,
            Some(RESOLVED_RECORD_RETENTION_CHOICES),
        )?;
    }

    Ok(())
}
