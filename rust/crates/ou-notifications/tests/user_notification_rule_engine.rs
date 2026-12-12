//! What a person's On-Call Rules send on a tick of the on-call worker, and the fallback
//! for a person with no rule for the page (Node's `UserOnCallLogService.getPagingRulesQuery`
//! and `handleNoMatchingNotificationRule`).

use chrono::{DateTime, Utc};
use ou_notifications::rules::{
    validate_membership_and_method_owner, NotificationChannel, OnCallRuleClaimStore,
    PlannedUserDelivery, RuleError, UserNotificationEventType, UserNotificationMethod,
    UserNotificationRule, UserNotificationRuleEngine, UserNotificationTickInput,
    UserRuleEvaluationPolicy, FALLBACK_CLAIM_KEY,
};
use std::collections::HashSet;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "project-1";
const USER: &str = "user-1";

fn now() -> Result<DateTime<Utc>, chrono::ParseError> {
    "2026-06-01T10:00:00Z".parse()
}

fn members() -> HashSet<String> {
    HashSet::from([USER.to_owned()])
}

/// A verified method of `user-1` in `project-1`.
fn method(id: &str, channel: NotificationChannel) -> UserNotificationMethod {
    UserNotificationMethod {
        id: id.to_owned(),
        project_id: PROJECT.to_owned(),
        user_id: USER.to_owned(),
        channel,
        destination: format!("{id}-destination"),
        is_verified: true,
        added_by_admin: false,
        is_critical_alert_enabled: false,
    }
}

/// `user-1`'s rule for created incidents of `severity`, sending at once through `method_id`.
fn rule(id: &str, method_id: &str, severity: Option<&str>) -> UserNotificationRule {
    UserNotificationRule {
        id: id.to_owned(),
        project_id: PROJECT.to_owned(),
        user_id: USER.to_owned(),
        event_type: UserNotificationEventType::IncidentCreated,
        severity_id: severity.map(str::to_owned),
        method_id: method_id.to_owned(),
        channel: NotificationChannel::Email,
        start_after_minutes: 0,
        repeat_every_minutes: 0,
        push_notification_level: None,
        is_opt_out: None,
    }
}

/// The first tick of `log-1`, a critical incident's page of `user-1`.
fn tick<'a>(
    project_members: &'a HashSet<String>,
    rules: &'a [UserNotificationRule],
    methods: &'a [UserNotificationMethod],
    now: DateTime<Utc>,
) -> UserNotificationTickInput<'a> {
    UserNotificationTickInput {
        log_id: "log-1",
        project_id: PROJECT,
        user_id: USER,
        event_type: UserNotificationEventType::IncidentCreated,
        severity_id: Some("sev-critical"),
        minutes_since_start: 0,
        is_acknowledged: false,
        now,
        project_members,
        rules,
        methods,
        fallback_account_email: None,
        policy: UserRuleEvaluationPolicy::default(),
    }
}

fn rule_ids(planned: &[PlannedUserDelivery]) -> Vec<Option<&str>> {
    planned.iter().map(|p| p.rule_id.as_deref()).collect()
}

#[test]
fn only_the_rules_of_the_pages_severity_send() -> TestResult {
    let members = members();
    let methods = [method("m-email", NotificationChannel::Email)];
    let rules = [
        rule("r-critical", "m-email", Some("sev-critical")),
        rule("r-minor", "m-email", Some("sev-minor")),
        // A rule of no severity never equals the page's severity.
        rule("r-none", "m-email", None),
    ];
    let planned = UserNotificationRuleEngine::plan_due_deliveries(
        &tick(&members, &rules, &methods, now()?),
        &OnCallRuleClaimStore::new(None),
    );
    assert_eq!(rule_ids(&planned), vec![Some("r-critical")]);
    Ok(())
}

#[test]
fn a_page_without_a_severity_runs_the_rules_of_every_severity() -> TestResult {
    let members = members();
    let methods = [method("m-email", NotificationChannel::Email)];
    let rules = [
        rule("r-critical", "m-email", Some("sev-critical")),
        rule("r-minor", "m-email", Some("sev-minor")),
        rule("r-none", "m-email", None),
    ];
    let input = UserNotificationTickInput {
        severity_id: None,
        ..tick(&members, &rules, &methods, now()?)
    };
    let planned =
        UserNotificationRuleEngine::plan_due_deliveries(&input, &OnCallRuleClaimStore::new(None));
    assert_eq!(
        rule_ids(&planned),
        vec![Some("r-critical"), Some("r-minor"), Some("r-none")]
    );
    Ok(())
}

#[test]
fn an_opt_out_of_no_severity_does_not_silence_a_critical_page() -> TestResult {
    let members = members();
    let methods = [method("m-email", NotificationChannel::Email)];
    let rules = [UserNotificationRule {
        is_opt_out: Some(true),
        ..rule("r-opt-out", "m-email", None)
    }];
    let planned = UserNotificationRuleEngine::plan_due_deliveries(
        &tick(&members, &rules, &methods, now()?),
        &OnCallRuleClaimStore::new(None),
    );
    assert_eq!(planned.len(), 1);
    assert!(planned[0].is_fallback);
    Ok(())
}

#[test]
fn a_rule_whose_method_is_gone_is_skipped() -> TestResult {
    let members = members();
    let methods = [method("m-email", NotificationChannel::Email)];
    let rules = [
        rule("r-gone", "m-deleted", Some("sev-critical")),
        rule("r-email", "m-email", Some("sev-critical")),
    ];
    let planned = UserNotificationRuleEngine::plan_due_deliveries(
        &tick(&members, &rules, &methods, now()?),
        &OnCallRuleClaimStore::new(None),
    );
    assert_eq!(rule_ids(&planned), vec![Some("r-email")]);
    Ok(())
}

#[test]
fn a_rule_whose_method_is_not_verified_is_skipped() -> TestResult {
    let members = members();
    let methods = [
        UserNotificationMethod {
            is_verified: false,
            ..method("m-email", NotificationChannel::Email)
        },
        method("m-sms", NotificationChannel::Sms),
    ];
    let rules = [
        rule("r-unverified", "m-email", Some("sev-critical")),
        rule("r-sms", "m-sms", Some("sev-critical")),
    ];
    let store = OnCallRuleClaimStore::new(None);
    let planned = UserNotificationRuleEngine::plan_due_deliveries(
        &tick(&members, &rules, &methods, now()?),
        &store,
    );
    assert_eq!(rule_ids(&planned), vec![Some("r-sms")]);
    assert!(!store.claim_keys("log-1").contains("r-unverified"));
    Ok(())
}

#[test]
fn a_rule_naming_somebody_elses_method_is_skipped() -> TestResult {
    let members = members();
    let methods = [
        UserNotificationMethod {
            user_id: "user-2".to_owned(),
            ..method("m-theirs", NotificationChannel::Sms)
        },
        UserNotificationMethod {
            project_id: "project-2".to_owned(),
            ..method("m-other-project", NotificationChannel::Call)
        },
    ];
    let rules = [
        rule("r-theirs", "m-theirs", Some("sev-critical")),
        rule("r-other-project", "m-other-project", Some("sev-critical")),
    ];
    let store = OnCallRuleClaimStore::new(None);
    let planned = UserNotificationRuleEngine::plan_due_deliveries(
        &tick(&members, &rules, &methods, now()?),
        &store,
    );
    assert!(planned.is_empty());
    assert!(store.claim_keys("log-1").is_empty());
    Ok(())
}

#[test]
fn the_owner_check_names_what_is_wrong() {
    let members = members();
    let theirs = UserNotificationMethod {
        user_id: "user-2".to_owned(),
        ..method("m-theirs", NotificationChannel::Sms)
    };
    assert!(matches!(
        validate_membership_and_method_owner(PROJECT, USER, &members, &theirs),
        Err(RuleError::Permission(msg)) if msg.contains("m-theirs does not belong to user user-1")
    ));
    assert!(matches!(
        validate_membership_and_method_owner(PROJECT, "user-9", &members, &theirs),
        Err(RuleError::Permission(msg)) if msg.contains("user-9 is not a member of project project-1")
    ));
}

#[test]
fn a_rule_listed_twice_sends_once() -> TestResult {
    let members = members();
    let methods = [method("m-email", NotificationChannel::Email)];
    let twice = rule("r-email", "m-email", Some("sev-critical"));
    let rules = [twice.clone(), twice];
    let planned = UserNotificationRuleEngine::plan_due_deliveries(
        &tick(&members, &rules, &methods, now()?),
        &OnCallRuleClaimStore::new(None),
    );
    assert_eq!(rule_ids(&planned), vec![Some("r-email")]);
    Ok(())
}

#[test]
fn with_no_rule_the_fallback_pages_their_first_method_by_priority() -> TestResult {
    let members = members();
    let methods = [
        method("m-sms", NotificationChannel::Sms),
        method("m-email", NotificationChannel::Email),
    ];
    let store = OnCallRuleClaimStore::new(None);
    let planned = UserNotificationRuleEngine::plan_due_deliveries(
        &tick(&members, &[], &methods, now()?),
        &store,
    );
    assert_eq!(planned.len(), 1);
    assert_eq!(planned[0].method.id, "m-email");
    assert_eq!(planned[0].rule_id, None);
    assert_eq!(planned[0].claim_key, FALLBACK_CLAIM_KEY);
    assert!(planned[0].is_fallback);
    assert!(store.claim_keys("log-1").contains(FALLBACK_CLAIM_KEY));
    Ok(())
}

#[test]
fn the_fallback_reaches_an_unverified_phone_an_admin_added() -> TestResult {
    let members = members();
    let methods = [UserNotificationMethod {
        is_verified: false,
        added_by_admin: true,
        ..method("m-sms", NotificationChannel::Sms)
    }];
    let planned = UserNotificationRuleEngine::plan_due_deliveries(
        &tick(&members, &[], &methods, now()?),
        &OnCallRuleClaimStore::new(None),
    );
    assert_eq!(planned.len(), 1);
    assert_eq!(planned[0].method.id, "m-sms");

    let input = UserNotificationTickInput {
        policy: UserRuleEvaluationPolicy {
            allow_unverified_admin_added_phone: false,
        },
        ..tick(&members, &[], &methods, now()?)
    };
    let planned =
        UserNotificationRuleEngine::plan_due_deliveries(&input, &OnCallRuleClaimStore::new(None));
    assert!(planned.is_empty());
    Ok(())
}

#[test]
fn the_fallback_never_picks_somebody_elses_method() -> TestResult {
    let members = members();
    let methods = [UserNotificationMethod {
        user_id: "user-2".to_owned(),
        ..method("m-email", NotificationChannel::Email)
    }];
    let input = UserNotificationTickInput {
        fallback_account_email: Some("  jane@example.com "),
        ..tick(&members, &[], &methods, now()?)
    };
    let planned =
        UserNotificationRuleEngine::plan_due_deliveries(&input, &OnCallRuleClaimStore::new(None));
    assert_eq!(planned.len(), 1);
    // Their account's own email instead, as a verified email of theirs.
    assert_eq!(planned[0].method.id, "account-email:user-1");
    assert_eq!(planned[0].method.user_id, USER);
    assert_eq!(planned[0].method.channel, NotificationChannel::Email);
    assert_eq!(planned[0].method.destination, "jane@example.com");
    assert!(planned[0].method.is_verified);
    Ok(())
}

#[test]
fn with_nothing_to_reach_them_by_the_fallback_sends_nothing() -> TestResult {
    let members = members();
    let store = OnCallRuleClaimStore::new(None);
    for account_email in [None, Some("   ")] {
        let input = UserNotificationTickInput {
            fallback_account_email: account_email,
            ..tick(&members, &[], &[], now()?)
        };
        assert!(UserNotificationRuleEngine::plan_due_deliveries(&input, &store).is_empty());
    }
    // Nothing was claimed: a method added later is still reached.
    assert!(store.claim_keys("log-1").is_empty());
    Ok(())
}

#[test]
fn the_fallback_goes_out_once_per_log() -> TestResult {
    let members = members();
    let methods = [method("m-email", NotificationChannel::Email)];
    let store = OnCallRuleClaimStore::new(None);
    let first = UserNotificationRuleEngine::plan_due_deliveries(
        &tick(&members, &[], &methods, now()?),
        &store,
    );
    assert_eq!(first.len(), 1);
    let next_minute = UserNotificationTickInput {
        minutes_since_start: 1,
        ..tick(&members, &[], &methods, now()?)
    };
    assert!(UserNotificationRuleEngine::plan_due_deliveries(&next_minute, &store).is_empty());
    Ok(())
}

#[test]
fn a_fallback_push_is_critical_on_a_device_that_opted_in() -> TestResult {
    let members = members();
    for opted_in in [true, false] {
        let methods = [UserNotificationMethod {
            is_critical_alert_enabled: opted_in,
            ..method("m-push", NotificationChannel::Push)
        }];
        let planned = UserNotificationRuleEngine::plan_due_deliveries(
            &tick(&members, &[], &methods, now()?),
            &OnCallRuleClaimStore::new(None),
        );
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].method.id, "m-push");
        assert_eq!(planned[0].is_critical_push, opted_in);
    }
    Ok(())
}
