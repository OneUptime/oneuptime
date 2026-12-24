//! The settings that hold the whole server process, applied once as it
//! starts (`ou_app::apply_process_settings`, #14400). Each test runs in a
//! process of its own (nextest), as these are the process's.

use ou_config::EnvSource;
use ou_notifications::email::{max_in_flight_per_config, HttpMailApi};
use ou_testkit::CapturedLog;
use std::time::Duration;

#[test]
fn what_the_settings_say_holds_every_mail_api_and_cache_generation_made_after() {
    let env = EnvSource::from_pairs([
        ("MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG", "3"),
        ("CACHE_GENERATIONS_SHARED_READ_TTL_MS", "250"),
    ]);
    ou_app::apply_process_settings(&env);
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
    ]);
    ou_app::apply_process_settings(&env);
    assert_eq!(max_in_flight_per_config(), 10);
    assert_eq!(
        ou_cache::generations::shared_read_ttl(),
        Duration::from_secs(1)
    );
    let invalid = ou_config::invalid_settings();
    assert!(invalid.contains(&"MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG".to_string()));
    assert!(invalid.contains(&"CACHE_GENERATIONS_SHARED_READ_TTL_MS".to_string()));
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
