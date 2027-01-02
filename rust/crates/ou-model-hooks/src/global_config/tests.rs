use super::hooks::*;
use super::overridden::assert_not_set_by_environment;
use super::validation::*;
use super::*;
use crate::deps::{ReadinessCacheInvalidator, ReadinessCacheInvalidatorRelay};
use ou_config::EnvSource;
use ou_db_pg::{
    find_table, DbError, HookContext, InMemoryPgExecutor, InteractionProps, ModelHooks, OnUpdate,
    PgService, PgServiceConfig, UpdateBy,
};
use parking_lot::Mutex;
use serde_json::json;
use serde_json::{Map, Value};
use uuid::Uuid;

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

/// Why a save of `column` is refused; `None` when it is not.
fn refused(column: &str, is_billing_enabled: bool) -> Option<String> {
    let data = map_of(json!({ column: null }));
    let props = InteractionProps::default();
    match assert_not_set_by_environment(&data, &props, is_billing_enabled) {
        Err(DbError::BadData(why)) => Some(why),
        Err(other) => Some(format!("refused for another reason: {other}")),
        Ok(()) => None,
    }
}

/// While a variable decides over a column, a save of the column is refused and told where it is
/// changed, whatever is sent. The columns beside it, and OneUptime's own writes, are not.
#[test]
fn what_a_variable_decides_is_not_saved() {
    let settings: [(&str, &[&str], &str); 6] = [
        (
            "GLOBAL_EMAIL_SERVER_TYPE",
            EMAIL_SETTINGS_COLUMNS,
            "This server's email settings cannot be changed here: set by GLOBAL_EMAIL_* in config.env (email in the Helm chart's values). Change it there and restart OneUptime.",
        ),
        (
            "GLOBAL_TWILIO_ACCOUNT_SID",
            TWILIO_ACCOUNT_COLUMNS,
            "This server's Twilio account cannot be changed here: set by GLOBAL_TWILIO_* in config.env (twilio in the Helm chart's values). Change it there and restart OneUptime.",
        ),
        (
            "GLOBAL_TWILIO_CALL_VOICE",
            &["twilioCallVoice"],
            "The voice of this server's calls cannot be changed here: set by GLOBAL_TWILIO_CALL_VOICE in config.env (twilio.callVoice in the Helm chart's values). Change it there and restart OneUptime.",
        ),
        (
            "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE",
            &["letProjectsChooseCallVoice"],
            "Whether projects choose the voice of their calls cannot be changed here: set by GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE in config.env (twilio.letProjectsChooseCallVoice in the Helm chart's values). Change it there and restart OneUptime.",
        ),
        (
            "GLOBAL_SMS_PROVIDER",
            SMS_PROVIDER_COLUMNS,
            "This server's SMS provider cannot be changed here: set by GLOBAL_SMS_PROVIDER in config.env (smsProvider in the Helm chart's values). Change it there and restart OneUptime.",
        ),
        (
            "GLOBAL_CALL_PROVIDER",
            CALL_PROVIDER_COLUMNS,
            "This server's call provider cannot be changed here: set by GLOBAL_CALL_PROVIDER in config.env (callProvider in the Helm chart's values). Change it there and restart OneUptime.",
        ),
    ];
    let every_column = || settings.iter().flat_map(|(_, columns, _)| columns.iter());
    for (variable, _, _) in &settings {
        std::env::remove_var(variable);
    }
    assert!(every_column().all(|column| refused(column, false).is_none()));
    for (variable, columns, why) in &settings {
        std::env::set_var(variable, "set");
        for column in every_column() {
            let expected = columns.contains(column).then_some(*why);
            assert_eq!(
                refused(column, false).as_deref(),
                expected,
                "{variable}: {column}"
            );
        }
        // One that is empty is not set.
        std::env::set_var(variable, " ");
        assert!(every_column().all(|column| refused(column, false).is_none()));
    }
    // A server that bills its projects never lets them choose: this save has its own refusal.
    std::env::set_var("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE", "true");
    assert_eq!(refused("letProjectsChooseCallVoice", true), None);

    // The gateway of both counts for the one of the two without a variable, and for neither once
    // each has one.
    std::env::set_var("GLOBAL_SMS_PROVIDER", "aws-sns");
    for column in PROVIDER_OF_BOTH_COLUMNS {
        assert_eq!(refused(column, false), None, "{column}");
    }
    std::env::set_var("GLOBAL_CALL_PROVIDER", "twilio");
    for column in PROVIDER_OF_BOTH_COLUMNS {
        assert_eq!(
            refused(column, false).as_deref(),
            Some("What this server sends SMS and calls through cannot be changed here: set by GLOBAL_SMS_PROVIDER and GLOBAL_CALL_PROVIDER in config.env (smsProvider and callProvider in the Helm chart's values). Change it there and restart OneUptime."),
            "{column}"
        );
        let data = map_of(json!({ *column: null }));
        assert!(assert_not_set_by_environment(&data, &InteractionProps::root(), false).is_ok());
    }
    // A secret file that cannot be read hides no variable.
    std::env::set_var(
        "GLOBAL_EMAIL_SMTP_PASSWORD_FILE",
        "/nonexistent/oneuptime/smtp-password",
    );
    std::env::set_var("GLOBAL_EMAIL_SERVER_TYPE", "SMTP");
    assert!(EnvSource::from_process_env().is_err());
    assert!(refused("smtpHost", false).is_some());
}

#[test]
fn five_retention_columns_accept_zero_as_forever_null_and_reject_bad_choices() {
    let mut data = map_of(json!({
        "notificationLogRetentionInDays": 0,
        "runLogRetentionInDays": "0",
        "aiHistoryRetentionInDays": "",
        "fullCheckRetentionInDays": 0,
        "monitorStatusHistoryRetentionInDays": 0,
    }));
    assert!(validate_choice_log_retentions(&mut data).is_ok());
    for col in [
        "notificationLogRetentionInDays",
        "runLogRetentionInDays",
        "aiHistoryRetentionInDays",
        "fullCheckRetentionInDays",
        "monitorStatusHistoryRetentionInDays",
    ] {
        assert_eq!(data.get(col), Some(&Value::Null), "{col} must become NULL");
    }

    // Valid explicit choices pass and coerce cleanly.
    let mut valid = map_of(json!({
        "notificationLogRetentionInDays": 90,
        "runLogRetentionInDays": 180,
        "aiHistoryRetentionInDays": 365,
        "fullCheckRetentionInDays": 90,
        "monitorStatusHistoryRetentionInDays": 730,
    }));
    assert!(validate_choice_log_retentions(&mut valid).is_ok());
    assert_eq!(valid.get("fullCheckRetentionInDays"), Some(&json!(90)));

    // Invalid choice off the allowlist is rejected.
    let mut bad_notif = map_of(json!({ "notificationLogRetentionInDays": 45 }));
    assert!(validate_choice_log_retentions(&mut bad_notif).is_err());

    let mut bad_full = map_of(json!({ "fullCheckRetentionInDays": 10 }));
    assert!(validate_choice_log_retentions(&mut bad_full).is_err());

    let mut bad_hist = map_of(json!({ "monitorStatusHistoryRetentionInDays": 15 }));
    assert!(validate_choice_log_retentions(&mut bad_hist).is_err());
}

#[test]
fn incident_and_alert_server_retentions_accept_zero_as_null_and_enforce_choices() {
    let mut data = map_of(json!({
        "defaultIncidentRetentionInDays": 0,
        "maxIncidentRetentionInDays": 0,
        "defaultAlertRetentionInDays": 90,
        "maxAlertRetentionInDays": 365,
    }));
    assert!(validate_retention_pair(
        &mut data,
        None,
        "defaultIncidentRetentionInDays",
        "maxIncidentRetentionInDays",
        None,
        Some(RESOLVED_RECORD_RETENTION_CHOICES),
    )
    .is_ok());
    assert_eq!(
        data.get("defaultIncidentRetentionInDays"),
        Some(&Value::Null)
    );
    assert_eq!(data.get("maxIncidentRetentionInDays"), Some(&Value::Null));
    assert!(validate_retention_pair(
        &mut data,
        None,
        "defaultAlertRetentionInDays",
        "maxAlertRetentionInDays",
        None,
        Some(RESOLVED_RECORD_RETENTION_CHOICES),
    )
    .is_ok());

    let mut invalid = map_of(json!({ "defaultIncidentRetentionInDays": 45 }));
    assert!(validate_retention_pair(
        &mut invalid,
        None,
        "defaultIncidentRetentionInDays",
        "maxIncidentRetentionInDays",
        None,
        Some(RESOLVED_RECORD_RETENTION_CHOICES),
    )
    .is_err());
}

/// What a write of the server's SMS and call settings is refused with, and what it stores.
#[test]
fn the_servers_sms_and_call_settings_are_checked_as_node_checks_them() {
    let refused = |data: Value, billing: bool| {
        let mut data = map_of(data);
        match validate_twilio_and_provider_settings(&mut data, billing) {
            Err(DbError::BadData(why)) => why,
            other => format!("not refused: {other:?} {data:?}"),
        }
    };
    let stored = |data: Value| {
        let mut data = map_of(data);
        let saved = validate_twilio_and_provider_settings(&mut data, false);
        assert!(saved.is_ok(), "{saved:?}");
        Value::Object(data)
    };

    // SMS numbers: commas, semicolons or lines between them, each a phone number as
    // `Phone` takes one; the other list is not this check's.
    stored(json!({
        "twilioSmsPhoneNumbers": "+1 415 555 1234; 07911 123456\n4155550123, (415) 555-0123,",
        "twilioSecondaryPhoneNumbers": "not checked",
    }));
    let example = "Write each number with its country code and separate them with commas, like +14155550123, +447700900123.";
    assert_eq!(
        refused(
            json!({ "twilioSmsPhoneNumbers": "+14155550123, call me" }),
            false
        ),
        format!("Twilio SMS Phone Numbers: \"call me\" is not a phone number. {example}")
    );
    assert_eq!(
        refused(json!({ "twilioSmsPhoneNumbers": "+1234567" }), false),
        format!("Twilio SMS Phone Numbers: \"+1234567\" is not a phone number. {example}")
    );
    let long = "1".repeat(100);
    assert_eq!(
        refused(json!({ "twilioSmsPhoneNumbers": long }), false),
        format!(
            "Twilio SMS Phone Numbers: \"{}…\" is not a phone number. {example}",
            "1".repeat(80)
        )
    );
    assert_eq!(
        refused(json!({ "twilioSmsPhoneNumbers": ["+14155550123"] }), false),
        "Twilio SMS Phone Numbers must be phone numbers separated by commas."
    );
    assert!(is_phone_number("+1 (415) 555-12345678"));
    assert!(!is_phone_number("+1 (415) 555-123456789"));
    assert!(!is_phone_number("415a5550123"));
    assert!(!is_phone_number(&format!("+1 {}", "2 ".repeat(15))));

    // What the account is used for, as written.
    stored(json!({ "twilioUsedFor": "SMS only" }));
    stored(json!({ "twilioUsedFor": null }));
    let uses = r#"Used For must be "Calls and SMS", "SMS only" or "Calls only""#;
    assert_eq!(
        refused(json!({ "twilioUsedFor": " SMS only" }), false),
        format!("{uses}, not \" SMS only\".")
    );
    assert_eq!(
        refused(json!({ "twilioUsedFor": "" }), false),
        format!("{uses}, not \"\".")
    );
    assert_eq!(
        refused(json!({ "twilioUsedFor": 5 }), false),
        format!("{uses}.")
    );

    // The voice: one from the list around which spaces are let go; empty is none.
    assert_eq!(
        stored(json!({ "twilioCallVoice": "  Polly.Joanna-Neural " }))["twilioCallVoice"],
        "Polly.Joanna-Neural"
    );
    assert_eq!(
        stored(json!({ "twilioCallVoice": "  " }))["twilioCallVoice"],
        Value::Null
    );
    assert_eq!(
        stored(json!({ "twilioCallVoice": null }))["twilioCallVoice"],
        Value::Null
    );
    let voices = CALL_VOICE_VALUES.join(", ");
    assert_eq!(
        refused(json!({ "twilioCallVoice": " Nope " }), false),
        format!("The call voice \" Nope \" is not one OneUptime offers. Choose one of {voices}, or leave it empty for your Twilio account's default voice.")
    );
    assert!(refused(json!({ "twilioCallVoice": { "a": 1 } }), false)
        .starts_with("The call voice \"[object Object]\" is not one"));

    // What OneUptime Cloud does not offer.
    assert_eq!(
        refused(json!({ "letProjectsChooseCallVoice": true }), true),
        PROJECT_CALL_VOICES_NOT_ON_CLOUD_MESSAGE
    );
    stored(json!({ "letProjectsChooseCallVoice": true }));
    assert_eq!(
        refused(
            json!({ "allowUnverifiedAdminPhoneNotifications": true }),
            true
        ),
        ADMIN_UNVERIFIED_PHONE_NOT_ON_CLOUD_MESSAGE
    );

    // What the server sends through, as written; none is Twilio.
    assert_eq!(
        stored(json!({ "callAndSmsProvider": null }))["callAndSmsProvider"],
        "Twilio"
    );
    stored(json!({ "callAndSmsProvider": "Gateway" }));
    let through = r#"Send SMS and Calls Through must be "Twilio" or "Gateway""#;
    assert_eq!(
        refused(json!({ "callAndSmsProvider": " Gateway " }), false),
        format!("{through}, not \" Gateway \".")
    );
    assert_eq!(
        refused(json!({ "callAndSmsProvider": 3 }), false),
        format!("{through}.")
    );

    // Each channel's provider: one that sends on it, in the catalog's words and order.
    stored(json!({ "smsProvider": "SMPP", "callProvider": "SIP Voice Gateway" }));
    stored(json!({ "smsProvider": null, "callProvider": null }));
    let sms = r#""Twilio", "AWS End User Messaging", "Amazon SNS", "Telnyx", "Vonage", "Plivo", "Azure Communication Services", "Sinch", "Gateway", "HTTP Template", "SMPP", "SNPP""#;
    let calls = r#""Twilio", "AWS End User Messaging", "Telnyx", "Vonage", "Plivo", "Azure Communication Services", "Sinch", "Gateway", "HTTP Template", "SIP Voice Gateway""#;
    assert_eq!(
        refused(json!({ "smsProvider": "SIP Voice Gateway" }), false),
        format!("SMS Provider: \"SIP Voice Gateway\" does not support SMS. Choose one of: {sms}.")
    );
    assert_eq!(
        refused(json!({ "callProvider": "Amazon SNS" }), false),
        format!(
            "Call Provider: \"Amazon SNS\" does not support voice calls. Choose one of: {calls}."
        )
    );
    assert_eq!(
        refused(json!({ "smsProvider": "" }), false),
        format!("SMS Provider must be one of {sms}, not \"\".")
    );
    assert_eq!(
        refused(json!({ "callProvider": " Twilio" }), false),
        format!("Call Provider must be one of {calls}, not \" Twilio\".")
    );
    assert_eq!(
        refused(json!({ "callProvider": false }), false),
        format!("Call Provider must be one of {calls}.")
    );

    // How Amazon SES is signed in to, as written.
    assert_eq!(
        stored(json!({ "amazonSesAuthenticationType": "" }))["amazonSesAuthenticationType"],
        Value::Null
    );
    let access = stored(
        json!({ "amazonSesAuthenticationType": "Access Key", "amazonSesAccessKeyId": "AKIA" }),
    );
    assert_eq!(access["amazonSesAccessKeyId"], "AKIA");
    let ses = r#"Amazon SES's Authentication Type must be "Access Key" or "Server IAM Role"."#;
    assert_eq!(
        refused(
            json!({ "amazonSesAuthenticationType": " Access Key" }),
            false
        ),
        ses
    );
    assert_eq!(
        refused(json!({ "amazonSesAuthenticationType": "  " }), false),
        ses
    );
    assert_eq!(
        refused(json!({ "amazonSesAuthenticationType": 1 }), false),
        ses
    );
}

/// An update of the account's use or numbers is refused only when it changes one of them and
/// leaves the account without the numbers its use takes.
#[test]
fn the_accounts_numbers_are_asked_for_only_when_a_write_changes_them() {
    let sms_only = "A Twilio config used for SMS only needs at least one number in Twilio SMS Phone Numbers: every SMS goes out from one of them.";
    let calls = |words: &str| {
        format!("A Twilio config used for {words} needs a Twilio Primary Phone Number: calls go out from it.")
    };
    let error =
        |stored: Value, written: Value| twilio_update_error(&map_of(stored), &map_of(written));

    // Saved again as it is - an older row without its numbers included.
    let bare = json!({ "twilioUsedFor": "SMS only", "twilioSmsPhoneNumbers": null });
    assert_eq!(
        error(bare.clone(), json!({ "twilioUsedFor": "SMS only" })),
        None
    );
    let listed = json!({ "twilioSmsPhoneNumbers": "+14155550123, +447700900123" });
    assert_eq!(
        error(
            listed.clone(),
            json!({ "twilioSmsPhoneNumbers": "+14155550123,+447700900123;" })
        ),
        None
    );
    // A change that leaves no SMS numbers to an account used for SMS only.
    assert_eq!(
        error(
            json!({ "twilioSmsPhoneNumbers": " ; " }),
            json!({ "twilioUsedFor": "SMS only" })
        ),
        Some(sms_only.to_string())
    );
    assert_eq!(error(listed, json!({ "twilioUsedFor": "SMS only" })), None);
    // A change that leaves no number to call from.
    let primary =
        json!({ "twilioUsedFor": "Calls only", "twilioPrimaryPhoneNumber": "+14155550123" });
    assert_eq!(
        error(primary.clone(), json!({ "twilioPrimaryPhoneNumber": "  " })),
        Some(calls("calls only"))
    );
    assert_eq!(
        error(
            primary,
            json!({ "twilioPrimaryPhoneNumber": "+14155550124" })
        ),
        None
    );
    // A use that is none of the uses is every use.
    assert_eq!(error(json!({}), json!({ "twilioUsedFor": "Fax" })), None);
    assert_eq!(
        error(
            json!({}),
            json!({ "twilioUsedFor": "Calls and SMS", "twilioPrimaryPhoneNumber": null })
        ),
        None
    );
    assert_eq!(
        error(
            json!({ "twilioPrimaryPhoneNumber": "+14155550123" }),
            json!({ "twilioPrimaryPhoneNumber": null })
        ),
        Some(calls("calls and SMS"))
    );
    assert_eq!(
        twilio_comparable("twilioSmsPhoneNumbers", Some(&json!(5))),
        ""
    );
    assert_eq!(js_text_of(&json!(0)), "");
}

/// Adding people without an invitation waits for a confirmation when it is turned on, and is
/// never turned on on OneUptime Cloud, whatever the database would read as on (#14611).
#[test]
fn adding_people_without_an_invitation_is_confirmed_and_never_on_cloud() {
    let write = |value: &Value| map_of(json!({ ADD_WITHOUT_INVITATION_COLUMN: value }));
    let refused = |value: &Value, is_billing_enabled: bool| match validate_adding_without_invitation(
        &write(value),
        is_billing_enabled,
    ) {
        Err(DbError::BadData(why)) => Some(why),
        Err(other) => Some(format!("refused for another reason: {other}")),
        Ok(()) => None,
    };
    for on in [json!(true), json!("true"), json!(1)] {
        assert!(needs_a_confirmation(&write(&on)), "{on}");
        assert_eq!(
            refused(&on, true).as_deref(),
            Some(ADD_WITHOUT_INVITATION_NOT_ON_CLOUD_MESSAGE),
            "{on}"
        );
        assert_eq!(refused(&on, false), None, "{on}");
    }
    for off in [json!(false), Value::Null] {
        assert!(!needs_a_confirmation(&write(&off)), "{off}");
        assert_eq!(refused(&off, true), None, "{off}");
    }
    assert!(!needs_a_confirmation(&map_of(json!({
        "suggestServerAccountsWhenInviting": true,
    }))));
}

/// The channels whose test a save starts again: those whose set-up it writes, as Node's
/// `ServerChannelSetup` lists them.
#[test]
fn a_save_starts_again_the_tests_of_the_channels_it_sets_up() {
    let channels = |data: Value| saved_sending_health_channels(&map_of(data));
    assert_eq!(
        channels(json!({ "twilioCallVoice": "Polly.Amy-Neural" })),
        Vec::<&str>::new()
    );
    assert_eq!(channels(json!({ "smsProvider": "SMPP" })), ["sms"]);
    assert_eq!(channels(json!({ "callProviderSecrets": null })), ["call"]);
    assert_eq!(channels(json!({ "twilioAuthToken": "t" })), ["sms", "call"]);
    assert_eq!(
        channels(json!({ "disablePushNotifications": true })),
        ["push"]
    );
    assert_eq!(
        channels(json!({ "telegramWebhookSecretToken": "s", "telegramPollForUpdates": true })),
        Vec::<&str>::new()
    );
    assert_eq!(
        channels(json!({ "telegramBotUsername": "bot" })),
        ["telegram"]
    );
    assert_eq!(
        channels(json!({ "metaWhatsAppAppId": "1", "smtpHost": "mail" })),
        ["email", "whatsapp"]
    );
}

/// The server's telemetry ingestion budgets as Node takes them (`TelemetryIngestionBudget`,
/// `applyTelemetryIngestionBudgetRules`): refused in its words, stored as numbers.
#[test]
fn the_servers_ingestion_budgets_are_held_to_nodes_rules() {
    let refused = |data: Value| match validate_global_telemetry_budgets(&mut map_of(data)) {
        Err(DbError::BadData(why)) => why,
        other => format!("not refused: {other:?}"),
    };
    let stored = |data: Value| {
        let mut data = map_of(data);
        let saved = validate_global_telemetry_budgets(&mut data);
        assert!(saved.is_ok(), "{saved:?}");
        Value::Object(data)
    };
    assert_eq!(
        refused(json!({ "logsDailyIngestionBudgetInGB": 0 })),
        "Logs daily budget is invalid. A daily budget must be more than 0\u{a0}GB per day. Leave it empty for no limit."
    );
    assert_eq!(
        refused(json!({ "securityEventsIngestionRateLimitInMBPerSecond": "abc" })),
        "Security events rate limit is invalid. A rate limit must be a number of MB per second."
    );
    assert_eq!(
        refused(json!({ "totalIngestionRateLimitInMBPerSecond": 2_000_000 })),
        "Total rate limit is invalid. A rate limit can be at most 1,000,000\u{a0}MB per second."
    );
    assert_eq!(
        refused(json!({ "totalDailyIngestionBudgetInGB": 1e-12 })),
        "Total daily budget is invalid. A daily budget must be at least one byte."
    );
    assert_eq!(
        refused(json!({ "tracesDailyIngestionBudgetInGB": "  " })),
        "Traces daily budget is invalid. A daily budget must be a number of GB per day."
    );
    assert_eq!(
        refused(json!({ "metricsIngestionRateLimitInMBPerSecond": true })),
        "Metrics rate limit is invalid. A rate limit must be a number of MB per second."
    );
    let budgets = stored(json!({
        "totalDailyIngestionBudgetInGB": "0x10",
        "profilesDailyIngestionBudgetInGB": " 2.5 ",
        "logsIngestionRateLimitInMBPerSecond": "",
        "tracesIngestionRateLimitInMBPerSecond": null,
    }));
    assert_eq!(budgets["totalDailyIngestionBudgetInGB"], 16);
    assert_eq!(budgets["profilesDailyIngestionBudgetInGB"], 2.5);
    assert_eq!(budgets["logsIngestionRateLimitInMBPerSecond"], Value::Null);
    assert_eq!(
        budgets["tracesIngestionRateLimitInMBPerSecond"],
        Value::Null
    );

    let percent = "The warning threshold must be a whole percent from 1 to 99.";
    for taken in ["50.0", "5e1", "+50", " 50 "] {
        let saved = stored(json!({ "telemetryIngestionBudgetWarningPercent": taken }));
        assert_eq!(
            saved["telemetryIngestionBudgetWarningPercent"], 50,
            "{taken}"
        );
    }
    for wrong in [json!(100), json!(0), json!(50.5), json!("abc"), json!(" ")] {
        let data = json!({ "telemetryIngestionBudgetWarningPercent": wrong });
        assert_eq!(refused(data), percent, "{wrong}");
    }
    let empty = stored(json!({ "telemetryIngestionBudgetWarningPercent": "" }));
    assert_eq!(empty["telemetryIngestionBudgetWarningPercent"], Value::Null);

    let time = "The reset time must be a time of day on the 24-hour clock, written HH:MM, for example 00:00 or 18:30.";
    for (written, kept) in [("9:30", "09:30"), (" 18:30 ", "18:30"), ("00:00", "00:00")] {
        let saved = stored(json!({ "telemetryIngestionBudgetResetTime": written }));
        assert_eq!(
            saved["telemetryIngestionBudgetResetTime"], kept,
            "{written}"
        );
    }
    for wrong in ["+9:30", "12:+5", "24:00", "9:5", "123:00", " "] {
        let data = json!({ "telemetryIngestionBudgetResetTime": wrong });
        assert_eq!(refused(data), time, "{wrong}");
    }
    let zone = "The reset time zone must be an IANA time zone, for example UTC, Europe/Berlin or America/New_York.";
    let saved = stored(json!({ "telemetryIngestionBudgetResetTimezone": " europe/berlin " }));
    assert_eq!(
        saved["telemetryIngestionBudgetResetTimezone"],
        "Europe/Berlin"
    );
    assert_eq!(
        refused(json!({ "telemetryIngestionBudgetResetTimezone": "Mars/Olympus" })),
        zone
    );
    assert_eq!(
        refused(json!({ "telemetryIngestionBudgetResetTimezone": 5 })),
        zone
    );
    let none = stored(
        json!({ "telemetryIngestionBudgetResetTimezone": "", "telemetryIngestionBudgetResetTime": null }),
    );
    assert_eq!(none["telemetryIngestionBudgetResetTimezone"], Value::Null);
    assert_eq!(none["telemetryIngestionBudgetResetTime"], Value::Null);
}

#[test]
fn provider_ses_and_telemetry_budget_validations_work() {
    let mut ses = map_of(json!({
        "amazonSesAuthenticationType": "Server IAM Role",
        "amazonSesAccessKeyId": "AKIAOLD",
        "amazonSesSecretAccessKey": "secret",
    }));
    assert!(validate_twilio_and_provider_settings(&mut ses, false).is_ok());
    assert_eq!(ses.get("amazonSesAccessKeyId"), Some(&Value::Null));
    assert_eq!(ses.get("amazonSesSecretAccessKey"), Some(&Value::Null));

    let mut bad_voice = map_of(json!({ "twilioCallVoice": "UnknownVoice" }));
    assert!(validate_twilio_and_provider_settings(&mut bad_voice, false).is_err());

    let mut cloud_only = map_of(json!({ "letProjectsChooseCallVoice": true }));
    assert!(validate_twilio_and_provider_settings(&mut cloud_only, true).is_err());
    assert!(validate_twilio_and_provider_settings(&mut cloud_only, false).is_ok());

    let mut bad_budget = map_of(json!({
        "telemetryIngestionBudgetWarningPercent": 100,
    }));
    assert!(validate_global_telemetry_budgets(&mut bad_budget).is_err());

    let mut bad_tz = map_of(json!({
        "telemetryIngestionBudgetResetTimezone": "Mars/Olympus",
    }));
    assert!(validate_global_telemetry_budgets(&mut bad_tz).is_err());

    let mut good_budget = map_of(json!({
        "telemetryIngestionBudgetMonthlyGb": 250,
        "telemetryIngestionBudgetWarningPercent": 80,
        "telemetryIngestionBudgetResetTime": "06:30",
        "telemetryIngestionBudgetResetTimezone": "America/New_York",
    }));
    assert!(validate_global_telemetry_budgets(&mut good_budget).is_ok());
}

#[test]
fn session_length_validation_matches_ou_auth_and_node_refusals() {
    let valid = map_of(json!({
        "sessionLengthInMinutes": 15,
        "sessionIdleTimeoutInMinutes": 43200,
        "useSeparateSsoSessionLengths": true,
        "ssoSessionLengthInMinutes": 525600,
        "ssoSessionIdleTimeoutInMinutes": null,
    }));
    assert!(validate_session_lengths(&valid).is_ok());

    let exact_float_int = map_of(json!({
        "sessionLengthInMinutes": 60.0,
        "sessionIdleTimeoutInMinutes": 30.0,
    }));
    assert!(validate_session_lengths(&exact_float_int).is_ok());

    // Session length refusals (below min, above max, string, fractional, boolean).
    for bad in [
        json!(14),
        json!(525601),
        json!("60"),
        json!(60.5),
        json!(true),
    ] {
        for col in ["sessionLengthInMinutes", "ssoSessionLengthInMinutes"] {
            let row = map_of(json!({ col: bad }));
            let result = validate_session_lengths(&row);
            assert!(
                matches!(&result, Err(DbError::BadData(msg)) if msg == SESSION_LENGTH_PROBLEM),
                "expected BadData({SESSION_LENGTH_PROBLEM}) for {col}={bad}, got {result:?}"
            );
        }
    }

    // Idle timeout refusals (below min, above max, string, fractional, boolean).
    for bad in [
        json!(14),
        json!(43201),
        json!("30"),
        json!(30.25),
        json!(false),
    ] {
        for col in [
            "sessionIdleTimeoutInMinutes",
            "ssoSessionIdleTimeoutInMinutes",
        ] {
            let row = map_of(json!({ col: bad }));
            let result = validate_session_lengths(&row);
            assert!(
                matches!(&result, Err(DbError::BadData(msg)) if msg == SESSION_IDLE_TIMEOUT_PROBLEM),
                "expected BadData({SESSION_IDLE_TIMEOUT_PROBLEM}) for {col}={bad}, got {result:?}"
            );
        }
    }

    // `useSeparateSsoSessionLengths` must be boolean or null.
    let null_flag = map_of(json!({ "useSeparateSsoSessionLengths": null }));
    assert!(validate_session_lengths(&null_flag).is_ok());
    for bad in [json!("true"), json!(1), json!(0), json!([])] {
        let row = map_of(json!({ "useSeparateSsoSessionLengths": bad }));
        let result = validate_session_lengths(&row);
        assert!(
            matches!(&result, Err(DbError::BadData(msg)) if msg == SEPARATE_SSO_SESSION_LENGTHS_PROBLEM),
            "expected BadData({SEPARATE_SSO_SESSION_LENGTHS_PROBLEM}) for flag={bad}, got {result:?}"
        );
    }
}

#[test]
fn integer_parsing_choices_formatting_and_retention_validation_cover_edges() {
    assert_eq!(parse_integer_value("x", &json!(10)).ok(), Some(10));
    assert_eq!(parse_integer_value("x", &json!(10.0)).ok(), Some(10));
    assert!(parse_integer_value("x", &json!(10.5)).is_err());
    assert_eq!(parse_integer_value("x", &json!("-42")).ok(), Some(-42));
    assert!(parse_integer_value("x", &json!("abc")).is_err());
    assert!(parse_integer_value("x", &json!(true)).is_err());

    assert_eq!(format_choices_list(&[]), "");
    assert_eq!(format_choices_list(&[30]), "30");
    assert_eq!(format_choices_list(&[30, 90, 365]), "30, 90 or 365");

    assert!(is_empty_retention_value(&Value::Null));
    assert!(is_empty_retention_value(&json!("  ")));
    assert!(is_empty_retention_value(&json!("0")));
    assert!(is_empty_retention_value(&json!(0)));
    assert!(is_empty_retention_value(&json!(0.0)));
    assert!(!is_empty_retention_value(&json!(30)));
    assert!(!is_empty_retention_value(&json!(false)));

    let mut row = map_of(json!({ "notificationLogRetentionInDays": "0" }));
    assert!(validate_choice_log_retentions(&mut row).is_ok());
    assert_eq!(
        row.get("notificationLogRetentionInDays"),
        Some(&Value::Null)
    );

    let mut row_bad = map_of(json!({ "notificationLogRetentionInDays": 17 }));
    assert!(validate_choice_log_retentions(&mut row_bad).is_err());
}

/// Past a number of days there is no date left to delete a row on, so the server's own rows are
/// kept for ten years at the most.
#[test]
fn the_days_the_server_keeps_its_own_rows_have_a_limit() {
    for column in DAYS_KEPT_COLUMNS {
        let saved = |days: &Value| validate_days_kept(&map_of(json!({ (*column): days })));
        for days in [json!(1), json!(3650), json!("30"), Value::Null] {
            assert!(saved(&days).is_ok(), "{column}: {days}");
        }
        let refusal = format!("{column} must be a whole number between 1 and 3650.");
        for days in [json!(0), json!(-1), json!(3651), json!("100000000")] {
            assert!(
                matches!(saved(&days), Err(DbError::BadData(why)) if why == refusal),
                "{column}: {days}"
            );
        }
    }
}

#[test]
fn global_config_gateway_telegram_budget_and_retention_validators_cover_edges() {
    assert!(format!(
        "{:?}",
        GlobalConfigHooks::new(None, AccessChangeRelay::new())
    )
    .contains("GlobalConfigHooks"));

    // BudgetValueKind::RateLimit & integer/percentage edge errors
    assert!(budget_value_problem(&json!(10), BudgetValueKind::RateLimit).is_none());
    assert!(budget_value_problem(&json!(-1), BudgetValueKind::RateLimit).is_some());
    assert!(parse_integer_value("col", &json!("99999999999999999999999999")).is_err());
    assert!(parse_integer_value("col", &json!(1e300)).is_err());

    // Telegram webhook secret validation
    assert!(
        validate_telegram_secret(&mut map_of(json!({ "telegramWebhookSecretToken": null })))
            .is_ok()
    );
    assert!(
        validate_telegram_secret(&mut map_of(json!({ "telegramWebhookSecretToken": 123 })))
            .is_err()
    );
    let mut blank_tg = map_of(json!({ "telegramWebhookSecretToken": "   " }));
    assert!(validate_telegram_secret(&mut blank_tg).is_ok());
    assert_eq!(blank_tg.get("telegramWebhookSecretToken"), Some(&json!("")));

    // Call & SMS gateway URL validation
    assert!(validate_gateway_url(&mut map_of(json!({ "callAndSmsGatewayUrl": null }))).is_ok());
    assert!(validate_gateway_url(&mut map_of(json!({ "callAndSmsGatewayUrl": 123 }))).is_err());
    let mut blank_gw = map_of(json!({ "callAndSmsGatewayUrl": "   " }));
    assert!(validate_gateway_url(&mut blank_gw).is_ok());
    assert_eq!(blank_gw.get("callAndSmsGatewayUrl"), Some(&Value::Null));
    assert!(
        validate_gateway_url(&mut map_of(json!({ "callAndSmsGatewayUrl": "not a url" }))).is_err()
    );
    assert!(validate_gateway_url(&mut map_of(
        json!({ "callAndSmsGatewayUrl": "http://[::1]:8080/send" })
    ))
    .is_err());
    assert!(validate_gateway_url(&mut map_of(
        json!({ "callAndSmsGatewayUrl": "https://[2001:db8::1]/send" })
    ))
    .is_ok());

    // Retention pair validation (upper bound & unbounded)
    assert!(validate_retention_pair(
        &mut map_of(json!({ "minCol": null, "maxCol": null })),
        None,
        "minCol",
        "maxCol",
        Some(365),
        None,
    )
    .is_ok());
    assert!(validate_retention_pair(
        &mut map_of(json!({ "maxCol": 500 })),
        None,
        "minCol",
        "maxCol",
        Some(365),
        None,
    )
    .is_err());
    assert!(validate_retention_pair(
        &mut map_of(json!({ "maxCol": 0 })),
        None,
        "minCol",
        "maxCol",
        None,
        None,
    )
    .is_err());

    // Session length non-number/non-string fallback
    assert!(session_length_setting_problem("unknownColumn", Some(&json!(10))).is_none());
}

#[test]
fn global_config_smtp_port_validation_rejects_out_of_range_and_non_integers() {
    for bad in [
        json!(70000),
        json!(65536),
        json!(-1),
        json!(587.5),
        json!(999_999_999_999_999i64),
        json!("70000"),
        json!("-1"),
        json!("abc"),
        json!({ "_type": "Port", "value": 70000 }),
        json!({ "_type": "Port", "value": -1 }),
        json!(true),
    ] {
        let mut row = map_of(json!({ "smtpPort": bad }));
        assert!(
            matches!(
                validate_smtp_port(&mut row),
                Err(DbError::BadData(ref msg)) if msg == "Port is not in valid format."
            ),
            "out-of-range smtpPort must be rejected with Port is not in valid format.: {row:?}"
        );
    }

    for (raw, expected) in [
        (json!(0), json!(0)),
        (json!(25), json!(25)),
        (json!(587), json!(587)),
        (json!(65535), json!(65535)),
        (json!("587"), json!(587)),
        (json!({ "_type": "Port", "value": 465 }), json!(465)),
        (json!(null), json!(null)),
        (json!(""), json!(null)),
        (json!("   "), json!(null)),
    ] {
        let mut row = map_of(json!({ "smtpPort": raw }));
        assert!(validate_smtp_port(&mut row).is_ok(), "failed for {raw:?}");
        assert_eq!(row.get("smtpPort"), Some(&expected));
    }
}

#[derive(Debug, Default)]
struct RecordingReadinessInvalidator {
    calls: Mutex<Vec<Option<String>>>,
}

impl ReadinessCacheInvalidator for RecordingReadinessInvalidator {
    fn clear_readiness_cache(&self, project_id: Option<&str>) {
        self.calls.lock().push(project_id.map(str::to_string));
    }
}

#[tokio::test]
async fn global_config_notification_policy_updates_clear_readiness_cache(
) -> Result<(), Box<dyn std::error::Error>> {
    let recorder = Arc::new(RecordingReadinessInvalidator::default());
    let relay = ReadinessCacheInvalidatorRelay::new();
    relay.fill(Arc::clone(&recorder) as Arc<dyn ReadinessCacheInvalidator>);
    let hooks = GlobalConfigHooks::new(None, AccessChangeRelay::new()).with_readiness_cache(relay);
    let table = find_table("GlobalConfig").ok_or("GlobalConfig table missing")?;
    let service = PgService::new(
        Arc::new(InMemoryPgExecutor::new()),
        PgServiceConfig::default(),
    );
    let ctx = HookContext {
        table,
        service: &service,
    };
    let id = Uuid::nil();

    // Unrelated switch does not clear readiness cache.
    let mut unrelated = OnUpdate::new(UpdateBy::by_id(
        id,
        map_of(json!({ "disableSignup": true })),
        InteractionProps::root(),
    ));
    hooks.on_update_success(ctx, &mut unrelated, &[id]).await?;
    assert!(recorder.calls.lock().is_empty());

    // Toggling allowUnverifiedAdminPhoneNotifications clears the readiness cache globally.
    let mut phone_policy = OnUpdate::new(UpdateBy::by_id(
        id,
        map_of(json!({ "allowUnverifiedAdminPhoneNotifications": true })),
        InteractionProps::root(),
    ));
    hooks
        .on_update_success(ctx, &mut phone_policy, &[id])
        .await?;
    assert_eq!(*recorder.calls.lock(), vec![None]);

    // Toggling disablePushNotifications clears the readiness cache globally.
    let mut push_policy = OnUpdate::new(UpdateBy::by_id(
        id,
        map_of(json!({ "disablePushNotifications": true })),
        InteractionProps::root(),
    ));
    hooks
        .on_update_success(ctx, &mut push_policy, &[id])
        .await?;
    assert_eq!(*recorder.calls.lock(), vec![None, None]);
    Ok(())
}
