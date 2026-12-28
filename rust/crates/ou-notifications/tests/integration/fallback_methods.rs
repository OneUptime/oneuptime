//! Where a page goes for which its person has no rule (Node's
//! `UserNotificationRuleService.chooseFallbackChannels`).

use ou_notifications::rules::{
    choose_fallback_methods, FallbackChannelPolicy, NotificationChannel, UserNotificationMethod,
    UserRuleEvaluationPolicy, WorkspacePlatform,
};
use std::collections::HashSet;

const PROJECT: &str = "project-1";
const USER: &str = "user-1";

/// A verified method of `user-1` in `project-1`.
fn method(id: &str, channel: NotificationChannel) -> UserNotificationMethod {
    UserNotificationMethod {
        id: id.to_owned(),
        project_id: PROJECT.to_owned(),
        user_id: USER.to_owned(),
        channel,
        is_verified: true,
        added_by_admin: false,
    }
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

/// A page without a rule goes to all that costs nothing: each device, address, chat account and
/// custom channel, in the order of the channels and then of when they were added. Of what costs something it goes
/// to one alone, on the first channel that is on: the number added last, which a number that
/// nobody verified does not replace.
#[test]
fn the_fallback_is_every_free_method_or_else_one_paid_one() {
    use NotificationChannel::{
        Call, CustomChannel, Email, Mattermost, MicrosoftTeams, Push, Slack, Sms, Telegram,
        Webhook, WhatsApp,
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
    methods.extend([
        method("pager", CustomChannel),
        method("second-pager", CustomChannel),
    ]);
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
            "mattermost",
            "pager",
            "second-pager"
        ]
    );
    policy.push_notifications_turned_off = true;
    policy
        .not_working_workspaces
        .extend([WorkspacePlatform::Slack, WorkspacePlatform::Mattermost]);
    assert_eq!(
        chosen(&methods, &policy),
        ["old-address", "address", "teams", "pager", "second-pager"]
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
