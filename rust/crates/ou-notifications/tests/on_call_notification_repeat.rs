//! A push rule's repeat schedule and push level, as Node's
//! `Common/Types/NotificationRule/NotificationRepeat.ts` and `PushNotificationLevel.ts`
//! define them.

use ou_notifications::rules::{
    get_due_repeat_number, get_due_rule_execution, get_first_owed_rule_execution,
    get_repeat_claim_key, get_repeat_every_minutes, get_rule_execution_due_after_minutes,
    is_critical_push_notification, is_opted_out, is_rule_fully_executed,
    validate_repeat_for_channel, NotificationChannel, PushNotificationLevel, RuleError,
    MAX_NOTIFICATION_REPEATS, REPEAT_EVERY_MINUTES_OPTIONS,
};
use std::collections::HashSet;

fn claimed(keys: &[&str]) -> HashSet<String> {
    keys.iter().map(|k| (*k).to_owned()).collect()
}

#[test]
fn an_interval_the_rules_page_does_not_offer_never_repeats() {
    for offered in REPEAT_EVERY_MINUTES_OPTIONS {
        assert_eq!(get_repeat_every_minutes(*offered), *offered);
    }
    assert_eq!(get_repeat_every_minutes(0), 0);
    // An unknown value must not start paging somebody every few minutes.
    assert_eq!(get_repeat_every_minutes(4), 0);
    assert_eq!(get_repeat_every_minutes(60), 0);
}

#[test]
fn a_rule_without_repeats_never_has_a_repeat_due() {
    assert_eq!(get_due_repeat_number(500, 0, 0), 0);
    assert_eq!(get_due_repeat_number(500, 0, 4), 0);
}

#[test]
fn the_latest_repeat_due_is_counted_from_the_first_push() {
    // First push after 5 minutes, then every 10.
    assert_eq!(get_due_repeat_number(3, 5, 10), 0, "first push not due yet");
    assert_eq!(get_due_repeat_number(5, 5, 10), 0);
    assert_eq!(get_due_repeat_number(14, 5, 10), 0);
    assert_eq!(get_due_repeat_number(15, 5, 10), 1);
    assert_eq!(get_due_repeat_number(37, 5, 10), 3);
}

#[test]
fn repeats_stop_after_the_last_one() {
    assert_eq!(
        get_due_repeat_number(5 + 10 * 500, 5, 10),
        MAX_NOTIFICATION_REPEATS
    );
}

#[test]
fn nothing_is_due_once_the_page_is_acknowledged() {
    assert_eq!(
        get_due_rule_execution(&claimed(&[]), "r1", 0, 1, 30, true),
        None
    );
}

#[test]
fn the_first_push_is_due_once_its_minutes_have_passed() {
    let none = claimed(&[]);
    assert_eq!(get_due_rule_execution(&none, "r1", 5, 0, 4, false), None);
    assert_eq!(get_due_rule_execution(&none, "r1", 5, 0, 5, false), Some(0));
}

#[test]
fn a_rule_that_does_not_repeat_sends_nothing_after_its_first_push() {
    assert_eq!(
        get_due_rule_execution(&claimed(&["r1"]), "r1", 0, 0, 90, false),
        None
    );
}

#[test]
fn a_repeat_already_claimed_is_not_sent_again() {
    let first_sent = claimed(&["r1"]);
    assert_eq!(
        get_due_rule_execution(&first_sent, "r1", 0, 2, 4, false),
        Some(2)
    );
    let repeat_sent = claimed(&["r1", "r1:repeat:2"]);
    assert_eq!(
        get_due_rule_execution(&repeat_sent, "r1", 0, 2, 5, false),
        None
    );
}

#[test]
fn a_rule_is_done_once_its_first_push_and_last_repeat_went_out() {
    assert!(!is_rule_fully_executed(&claimed(&[]), "r1", 0));
    assert!(is_rule_fully_executed(&claimed(&["r1"]), "r1", 0));
    assert!(!is_rule_fully_executed(&claimed(&["r1"]), "r1", 5));
    let last = get_repeat_claim_key("r1", MAX_NOTIFICATION_REPEATS);
    assert_eq!(last, "r1:repeat:10");
    assert!(is_rule_fully_executed(
        &claimed(&["r1", last.as_str()]),
        "r1",
        5
    ));
}

#[test]
fn a_first_push_and_the_first_repeat_stand_for_themselves() {
    let none = claimed(&[]);
    assert_eq!(get_first_owed_rule_execution(&none, "r1", 0), 0);
    assert_eq!(get_first_owed_rule_execution(&none, "r1", 1), 1);
}

#[test]
fn a_late_repeat_was_owed_since_the_one_after_the_last_sent() {
    let repeat_two_sent = claimed(&["r1", "r1:repeat:2"]);
    assert_eq!(get_first_owed_rule_execution(&repeat_two_sent, "r1", 5), 3);
    // With no repeat sent at all, it was owed since the first repeat.
    assert_eq!(get_first_owed_rule_execution(&claimed(&["r1"]), "r1", 5), 1);
    // A number past the last repeat is the last repeat.
    let ninth_sent = claimed(&["r1", "r1:repeat:9"]);
    assert_eq!(get_first_owed_rule_execution(&ninth_sent, "r1", 25), 10);
}

#[test]
fn a_delivery_comes_due_after_its_first_push_and_its_repeats() {
    assert_eq!(get_rule_execution_due_after_minutes(5, 10, 0), 5);
    assert_eq!(get_rule_execution_due_after_minutes(5, 10, 3), 35);
    // Never past the last repeat, and an unknown interval does not repeat.
    assert_eq!(get_rule_execution_due_after_minutes(5, 10, 99), 105);
    assert_eq!(get_rule_execution_due_after_minutes(5, 4, 3), 5);
}

#[test]
fn repeats_are_offered_on_push_rules_only() -> Result<(), RuleError> {
    validate_repeat_for_channel(0, NotificationChannel::Email)?;
    validate_repeat_for_channel(5, NotificationChannel::Push)?;
    assert!(matches!(
        validate_repeat_for_channel(4, NotificationChannel::Push),
        Err(RuleError::Validation(msg)) if msg.contains("unsupported repeat_every_minutes: 4")
    ));
    assert!(matches!(
        validate_repeat_for_channel(5, NotificationChannel::Sms),
        Err(RuleError::Validation(msg)) if msg.contains("only supported for Push")
    ));
    Ok(())
}

#[test]
fn a_push_is_critical_only_on_a_device_that_opted_in() {
    assert!(!is_critical_push_notification(
        Some(PushNotificationLevel::Critical),
        false
    ));
    assert!(!is_critical_push_notification(None, false));
    assert!(is_critical_push_notification(
        Some(PushNotificationLevel::Critical),
        true
    ));
    // A rule written before the level existed pages at the default, Critical.
    assert!(is_critical_push_notification(None, true));
    assert!(!is_critical_push_notification(
        Some(PushNotificationLevel::Standard),
        true
    ));
}

#[test]
fn only_an_explicit_true_opts_out() {
    assert!(is_opted_out(Some(true)));
    assert!(!is_opted_out(Some(false)));
    // NULL on every rule written before the column existed.
    assert!(!is_opted_out(None));
}
