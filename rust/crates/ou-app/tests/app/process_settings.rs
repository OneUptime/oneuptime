//! The settings that hold the whole server process, applied once as it
//! starts (`ou_app::apply_process_settings`, #14400). Each test runs in a
//! process of its own (nextest), as these are the process's.

use ou_config::EnvSource;
use ou_notifications::email::{max_in_flight_per_config, HttpMailApi};
use ou_testkit::CapturedLog;
use std::time::Duration;

#[test]
fn what_the_settings_say_holds_every_mail_api_cache_generation_and_record_after() {
    let env = EnvSource::from_pairs([
        ("MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG", "3"),
        ("CACHE_GENERATIONS_SHARED_READ_TTL_MS", "250"),
        ("TELEMETRY_MAX_AGE_DAYS", "1500"),
    ]);
    ou_app::apply_process_settings(&env);
    assert_eq!(ou_telemetry::kept_times::max_age_days(), 1_500);
    assert_eq!(max_in_flight_per_config(), 3);
    assert_eq!(HttpMailApi::default().max_in_flight_per_config, 3);
    assert_eq!(
        ou_cache::generations::shared_read_ttl(),
        Duration::from_millis(250)
    );
}

#[test]
fn unset_or_unusable_they_are_nodes_defaults() {
    let env = EnvSource::from_pairs([
        ("MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG", "0"),
        ("CACHE_GENERATIONS_SHARED_READ_TTL_MS", "50"),
        ("TELEMETRY_MAX_AGE_DAYS", "4000"),
    ]);
    ou_app::apply_process_settings(&env);
    assert_eq!(max_in_flight_per_config(), 10);
    assert_eq!(ou_telemetry::kept_times::max_age_days(), 400);
    assert_eq!(
        ou_cache::generations::shared_read_ttl(),
        Duration::from_secs(1)
    );
    let invalid = ou_config::invalid_settings();
    assert!(invalid.contains(&"MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG".to_string()));
    assert!(invalid.contains(&"CACHE_GENERATIONS_SHARED_READ_TTL_MS".to_string()));
    assert!(invalid.contains(&"TELEMETRY_MAX_AGE_DAYS".to_string()));
    ou_app::apply_process_settings(&EnvSource::new());
    assert_eq!(max_in_flight_per_config(), 10);
}

#[test]
fn what_is_wrong_with_the_core_routes_settings_is_told_to_oneuptime_health_at_start() {
    // As OneUptime Health's invalid-environment-config finding reads it (#14955).
    let env = EnvSource::from_pairs([
        ("NOTIFICATION_VERIFICATION_MAX_ATTEMPTS", "0"),
        ("NOTIFICATION_VERIFICATION_RESEND_COOLDOWN_SECONDS", "1m"),
        ("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", "ten"),
        ("NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES", "30"),
    ]);
    ou_app::apply_process_settings(&env);
    let invalid = ou_config::invalid_settings();
    for key in [
        "NOTIFICATION_VERIFICATION_MAX_ATTEMPTS",
        "NOTIFICATION_VERIFICATION_RESEND_COOLDOWN_SECONDS",
        "ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN",
    ] {
        assert!(invalid.contains(&key.to_string()), "{key}: {invalid:?}");
    }
    // A value it takes is not named.
    assert!(!invalid.contains(&"NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES".to_string()));
}

#[test]
fn an_entry_of_the_private_server_list_that_cannot_be_read_is_named_once_in_the_log() {
    let log = CapturedLog::default();
    let _listening = log.listen();
    let env = EnvSource::from_pairs([(
        "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
        "mattermost.internal 10.0.0.256",
    )]);
    ou_app::apply_process_settings(&env);
    let said: Vec<String> = log
        .lines()
        .into_iter()
        .filter(|line| line.contains("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("WARN "), "{said:?}");
    assert!(
        said[0].contains("allow nothing: \"10.0.0.256\"."),
        "{said:?}"
    );
}

#[test]
fn what_is_wrong_with_the_variables_of_email_sms_and_calls_is_said_once_in_the_log() {
    let log = CapturedLog::default();
    let _listening = log.listen();
    let secret = ["not", "for", "the", "log"].join("-");
    let env = EnvSource::from_pairs([
        ("GLOBAL_EMAIL_SERVER_TYPE", "sendgrid"),
        ("GLOBAL_EMAIL_SENDGRID_API_KEY", secret.as_str()),
        ("GLOBAL_EMAIL_FROM_EMAIL", "nobody"),
        ("GLOBAL_EMAIL_FROM_NAME", "Alerts"),
        ("GLOBAL_TWILIO_ACCOUNT_SID", "AC1"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", secret.as_str()),
        ("GLOBAL_TWILIO_CALL_VOICE", "Polly.Joanna"),
        ("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE", "true"),
        ("GLOBAL_CALL_PROVIDER", "Pigeon"),
        ("BILLING_ENABLED", "true"),
    ]);
    ou_app::apply_process_settings(&env);
    let said = log.lines();
    for (variable, begins) in [
        (
            "GLOBAL_EMAIL_SERVER_TYPE",
            "The email settings set by environment variables cannot send: GLOBAL_EMAIL_FROM_EMAIL",
        ),
        (
            "GLOBAL_TWILIO_ACCOUNT_SID",
            "The Twilio account set by environment variables cannot send: GLOBAL_TWILIO_PRIMARY",
        ),
        (
            "GLOBAL_TWILIO_CALL_VOICE",
            "GLOBAL_TWILIO_CALL_VOICE: \"Polly.Joanna\" is not a voice",
        ),
        (
            "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE",
            "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE is set, but this server bills",
        ),
        (
            "GLOBAL_CALL_PROVIDER",
            "GLOBAL_CALL_PROVIDER is set to an unknown provider",
        ),
    ] {
        let begins = format!("WARN {begins}");
        let of_it: Vec<&String> = said
            .iter()
            .filter(|line| line.starts_with(&begins))
            .collect();
        assert_eq!(of_it.len(), 1, "{variable}: {said:?}");
        assert!(of_it[0].contains(&format!("key={variable}")), "{of_it:?}");
    }
    assert!(!said.iter().any(|line| line.contains(&secret)), "{said:?}");
}

#[test]
fn a_microsoft_cloud_that_is_not_one_is_said_once_in_the_log_and_in_oneuptime_health() {
    let log = CapturedLog::default();
    let _listening = log.listen();
    let said_of = |cloud: &str| {
        let env = EnvSource::from_pairs([("MICROSOFT_TEAMS_CLOUD", cloud)]);
        ou_app::apply_process_settings(&env);
        let mut said = log.lines();
        said.retain(|line| line.contains("MICROSOFT_TEAMS_CLOUD"));
        said
    };
    let is_invalid =
        || ou_config::invalid_settings().contains(&"MICROSOFT_TEAMS_CLOUD".to_string());

    // Each of these names a cloud, or leaves it at the commercial one.
    for cloud in ["", " ", "commercial", "gcc", "gcc-high", "GCC_HIGH", "dod"] {
        assert!(said_of(cloud).is_empty(), "{cloud}");
        assert!(!is_invalid(), "{cloud}");
    }
    let said = said_of("gcc-hihg ");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("WARN "), "{said:?}");
    let sentence = "MICROSOFT_TEAMS_CLOUD is \"gcc-hihg\", which names no Microsoft cloud. \
                    Set it to gcc, gcc-high or dod, or leave it unset for the commercial cloud.";
    assert!(said[0].contains(sentence), "{said:?}");
    assert!(is_invalid());
}
