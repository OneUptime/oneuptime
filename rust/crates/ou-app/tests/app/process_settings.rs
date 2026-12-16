//! The settings that hold the whole server process, applied once as it
//! starts (`ou_app::apply_process_settings`, #14400). Each test runs in a
//! process of its own (nextest), as these are the process's.

use ou_config::EnvSource;
use ou_notifications::email::{max_in_flight_per_config, HttpMailApi};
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
