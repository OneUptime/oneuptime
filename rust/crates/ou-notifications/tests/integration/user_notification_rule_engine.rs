//! What a person's On-Call Rules send on a tick of the on-call worker, and the fallback
//! for a person with no rule for the page (Node's `UserOnCallLogService.getPagingRulesQuery`
//! and `handleNoMatchingNotificationRule`).

use chrono::{DateTime, Utc};
use ou_notifications::rules::{
    choose_fallback_methods, validate_membership_and_method_owner, FallbackChannelPolicy,
    NotificationChannel, OnCallRuleClaimStore, PlannedUserDelivery, RuleError,
    UserNotificationEventType, UserNotificationMethod, UserNotificationRule,
    UserNotificationRuleEngine, UserNotificationTickInput, UserRuleEvaluationPolicy,
    WorkspacePlatform, FALLBACK_CLAIM_KEY,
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
fn the_fallback_never_picks_somebody_elses_method_or_account_email() -> TestResult {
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
    assert!(
        planned.is_empty(),
        "Node's chooseFallbackChannels never pages the account email or another user's method"
    );
    Ok(())
}

#[test]
fn choose_fallback_pages_all_free_channels_and_skips_paid_and_broken_workspaces() -> TestResult {
    let members = members();
    let methods = [
        method("m-push", NotificationChannel::Push),
        method("m-email", NotificationChannel::Email),
        method("m-slack", NotificationChannel::Slack),
        method("m-teams", NotificationChannel::MicrosoftTeams),
        method("m-mm", NotificationChannel::Mattermost),
        method("m-custom-1", NotificationChannel::CustomChannel),
        method("m-custom-2", NotificationChannel::CustomChannel),
        method("m-sms", NotificationChannel::Sms),
        method("m-webhook", NotificationChannel::Webhook),
    ];

    // All free channels working: Push, Email, Slack, Teams, Mattermost, both CustomChannels paged; SMS & Webhook skipped.
    let planned = UserNotificationRuleEngine::plan_due_deliveries_with_fallback_policy(
        &tick(&members, &[], &methods, now()?),
        &OnCallRuleClaimStore::new(None),
        &FallbackChannelPolicy::default(),
    );
    let ids: Vec<&str> = planned.iter().map(|p| p.method.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "m-push",
            "m-email",
            "m-slack",
            "m-teams",
            "m-mm",
            "m-custom-1",
            "m-custom-2"
        ]
    );

    // Push turned off + Slack workspace broken -> skips Push and Slack.
    let policy = FallbackChannelPolicy {
        push_notifications_turned_off: true,
        not_working_workspaces: HashSet::from([WorkspacePlatform::Slack]),
        ..FallbackChannelPolicy::default()
    };
    let planned = UserNotificationRuleEngine::plan_due_deliveries_with_fallback_policy(
        &tick(&members, &[], &methods, now()?),
        &OnCallRuleClaimStore::new(None),
        &policy,
    );
    let ids: Vec<&str> = planned.iter().map(|p| p.method.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["m-email", "m-teams", "m-mm", "m-custom-1", "m-custom-2"]
    );
    Ok(())
}

#[test]
fn choose_fallback_selects_one_permitted_paid_channel_in_order_or_webhook() -> TestResult {
    let members = members();
    let methods = [
        method("m-webhook", NotificationChannel::Webhook),
        method("m-tg", NotificationChannel::Telegram),
        method("m-wa", NotificationChannel::WhatsApp),
        method("m-call", NotificationChannel::Call),
        method("m-sms", NotificationChannel::Sms),
    ];

    // All paid allowed -> only SMS.
    let p1 = UserNotificationRuleEngine::plan_due_deliveries_with_fallback_policy(
        &tick(&members, &[], &methods, now()?),
        &OnCallRuleClaimStore::new(None),
        &FallbackChannelPolicy::default(),
    );
    assert_eq!(
        p1.iter().map(|p| p.method.id.as_str()).collect::<Vec<_>>(),
        vec!["m-sms"]
    );

    // SMS disabled -> only Call.
    let p2 = UserNotificationRuleEngine::plan_due_deliveries_with_fallback_policy(
        &tick(&members, &[], &methods, now()?),
        &OnCallRuleClaimStore::new(None),
        &FallbackChannelPolicy {
            enable_sms_notifications: false,
            ..FallbackChannelPolicy::default()
        },
    );
    assert_eq!(
        p2.iter().map(|p| p.method.id.as_str()).collect::<Vec<_>>(),
        vec!["m-call"]
    );

    // SMS + Call disabled -> only WhatsApp.
    let p3 = UserNotificationRuleEngine::plan_due_deliveries_with_fallback_policy(
        &tick(&members, &[], &methods, now()?),
        &OnCallRuleClaimStore::new(None),
        &FallbackChannelPolicy {
            enable_sms_notifications: false,
            enable_call_notifications: false,
            ..FallbackChannelPolicy::default()
        },
    );
    assert_eq!(
        p3.iter().map(|p| p.method.id.as_str()).collect::<Vec<_>>(),
        vec!["m-wa"]
    );

    // SMS + Call + WhatsApp disabled -> only Telegram.
    let p4 = UserNotificationRuleEngine::plan_due_deliveries_with_fallback_policy(
        &tick(&members, &[], &methods, now()?),
        &OnCallRuleClaimStore::new(None),
        &FallbackChannelPolicy {
            enable_sms_notifications: false,
            enable_call_notifications: false,
            enable_whatsapp_notifications: false,
            ..FallbackChannelPolicy::default()
        },
    );
    assert_eq!(
        p4.iter().map(|p| p.method.id.as_str()).collect::<Vec<_>>(),
        vec!["m-tg"]
    );

    // All paid disabled -> Webhook.
    let p5 = UserNotificationRuleEngine::plan_due_deliveries_with_fallback_policy(
        &tick(&members, &[], &methods, now()?),
        &OnCallRuleClaimStore::new(None),
        &FallbackChannelPolicy {
            enable_sms_notifications: false,
            enable_call_notifications: false,
            enable_whatsapp_notifications: false,
            enable_telegram_notifications: false,
            ..FallbackChannelPolicy::default()
        },
    );
    assert_eq!(
        p5.iter().map(|p| p.method.id.as_str()).collect::<Vec<_>>(),
        vec!["m-webhook"]
    );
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

/// Table-driven Node `UserNotificationRuleService.chooseFallbackChannels` parity tests (#14110).
#[test]
fn choose_fallback_methods_table_driven_node_parity_matrix() {
    let admin_unverified_sms = UserNotificationMethod {
        is_verified: false,
        added_by_admin: true,
        ..method("m-sms-admin", NotificationChannel::Sms)
    };
    let self_unverified_sms = UserNotificationMethod {
        is_verified: false,
        added_by_admin: false,
        ..method("m-sms-unverified", NotificationChannel::Sms)
    };
    let custom_ch = method("m-custom", NotificationChannel::CustomChannel);
    let slack_ch = method("m-slack", NotificationChannel::Slack);
    let teams_ch = method("m-teams", NotificationChannel::MicrosoftTeams);
    let push_ch = method("m-push", NotificationChannel::Push);
    let webhook_ch = method("m-webhook", NotificationChannel::Webhook);

    // 1. Push turned off + Slack broken -> Teams + CustomChannel still paged as free, paid SMS untouched.
    let mut broken = HashSet::new();
    broken.insert(WorkspacePlatform::Slack);
    let chosen = choose_fallback_methods(
        PROJECT,
        USER,
        &[
            push_ch.clone(),
            slack_ch.clone(),
            teams_ch.clone(),
            custom_ch.clone(),
            admin_unverified_sms.clone(),
        ],
        UserRuleEvaluationPolicy::default(),
        &FallbackChannelPolicy {
            push_notifications_turned_off: true,
            not_working_workspaces: broken,
            ..FallbackChannelPolicy::default()
        },
    );
    let ids: Vec<&str> = chosen.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["m-teams", "m-custom"]);

    // 2. No free channels + admin-added unverified SMS allowed by policy -> pages admin-added SMS.
    let chosen_admin_sms = choose_fallback_methods(
        PROJECT,
        USER,
        &[
            self_unverified_sms.clone(),
            admin_unverified_sms.clone(),
            webhook_ch.clone(),
        ],
        UserRuleEvaluationPolicy {
            allow_unverified_admin_added_phone: true,
        },
        &FallbackChannelPolicy::default(),
    );
    assert_eq!(
        chosen_admin_sms
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m-sms-admin"]
    );

    // 3. Same methods when allow_unverified_admin_added_phone = false -> skips unverified SMS, falls back to Webhook.
    let chosen_wh = choose_fallback_methods(
        PROJECT,
        USER,
        &[self_unverified_sms, admin_unverified_sms, webhook_ch],
        UserRuleEvaluationPolicy {
            allow_unverified_admin_added_phone: false,
        },
        &FallbackChannelPolicy::default(),
    );
    assert_eq!(
        chosen_wh.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        vec!["m-webhook"]
    );
}

/// A page without a rule goes to all that costs nothing: each device, address and chat account,
/// in the order of the channels and then of when they were added. Of what costs something it goes
/// to one alone, on the first channel that is on: the number added last, which a number that
/// nobody verified does not replace.
#[test]
fn the_fallback_is_every_free_method_or_else_one_paid_one() {
    use NotificationChannel::{
        Call, Email, Mattermost, MicrosoftTeams, Push, Slack, Sms, Telegram, Webhook, WhatsApp,
    };
    let nobodys = |id: &str, channel| UserNotificationMethod {
        is_verified: false,
        ..method(id, channel)
    };
    let another = UserNotificationMethod {
        user_id: "somebody-else".to_string(),
        ..method("their-phone", Push)
    };
    let paid = vec![
        method("old-number", Sms),
        method("number", Sms),
        nobodys("new-number", Sms),
        method("call", Call),
        method("whatsapp", WhatsApp),
        method("telegram", Telegram),
        method("webhook", Webhook),
    ];
    let mut methods = vec![
        method("old-address", Email),
        method("old-phone", Push),
        method("slack", Slack),
        method("teams", MicrosoftTeams),
        method("mattermost", Mattermost),
        another,
        method("phone", Push),
        nobodys("new-phone", Push),
        method("browser", Push),
        method("address", Email),
        method("second-slack", Slack),
    ];
    methods.extend(paid.clone());
    let chosen = |methods: &[UserNotificationMethod], policy: &FallbackChannelPolicy| {
        let may_use = UserRuleEvaluationPolicy::default();
        choose_fallback_methods(PROJECT, USER, methods, may_use, policy)
            .into_iter()
            .map(|method| method.id)
            .collect::<Vec<_>>()
    };
    let mut policy = FallbackChannelPolicy::default();
    assert_eq!(
        chosen(&methods, &policy),
        [
            "old-phone",
            "phone",
            "browser",
            "old-address",
            "address",
            "slack",
            "second-slack",
            "teams",
            "mattermost"
        ]
    );
    policy.push_notifications_turned_off = true;
    policy
        .not_working_workspaces
        .extend([WorkspacePlatform::Slack, WorkspacePlatform::Mattermost]);
    assert_eq!(
        chosen(&methods, &policy),
        ["old-address", "address", "teams"]
    );

    assert_eq!(chosen(&paid, &policy), ["number"]);
    policy.enable_sms_notifications = false;
    assert_eq!(chosen(&paid, &policy), ["call"]);
    policy.enable_call_notifications = false;
    assert_eq!(chosen(&paid, &policy), ["whatsapp"]);
    policy.enable_whatsapp_notifications = false;
    assert_eq!(chosen(&paid, &policy), ["telegram"]);
    policy.enable_telegram_notifications = false;
    assert_eq!(chosen(&paid, &policy), ["webhook"]);
    assert!(chosen(&[], &policy).is_empty());
}
