//! Enterprise Team Compliance evaluator & PostgreSQL loader (`#14482`).
//!
//! Ports Node's `ee/Server/TeamCompliance/{TeamComplianceEvaluator,TeamComplianceService}.ts`
//! and `packages/Common/Types/Team/{ComplianceRule,TeamComplianceStatus,TeamComplianceFindings}.ts`:
//! evaluates all 14 `ComplianceRuleType` kinds (10 notification method rules and 4 on-call rule
//! kinds, per severity and per channel), opt-outs, foreign-method refusal, switched-off project
//! channels, and custom channel availability, producing Node's exact `TeamComplianceStatusJSON`.

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Catalog-ordered notification channels supported by team compliance rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ComplianceChannel {
    /// Voice call (`UserCall`).
    Call,
    /// SMS (`UserSMS`).
    #[serde(rename = "SMS")]
    Sms,
    /// Push notification (`UserPush`).
    Push,
    /// Email (`UserEmail`).
    Email,
    /// WhatsApp (`UserWhatsApp`).
    WhatsApp,
    /// Telegram (`UserTelegram`).
    Telegram,
    /// Slack (`UserSlack`).
    Slack,
    /// Microsoft Teams (`UserMicrosoftTeams`).
    MicrosoftTeams,
    /// Mattermost (`UserMattermost`).
    Mattermost,
    /// Webhook (`UserWebhook`, no verification step).
    Webhook,
    /// Installation-wide custom notification channel (`CustomNotificationChannel`).
    CustomChannel,
}

/// Catalog order of every compliance channel (matching `COMPLIANCE_CHANNEL_DEFINITIONS`).
pub const ALL_CHANNELS: [ComplianceChannel; 11] = [
    ComplianceChannel::Call,
    ComplianceChannel::Sms,
    ComplianceChannel::Push,
    ComplianceChannel::Email,
    ComplianceChannel::WhatsApp,
    ComplianceChannel::Telegram,
    ComplianceChannel::Slack,
    ComplianceChannel::MicrosoftTeams,
    ComplianceChannel::Mattermost,
    ComplianceChannel::Webhook,
    ComplianceChannel::CustomChannel,
];

/// The 10 per-member method channels in catalog order (every channel except `CustomChannel`).
pub const METHOD_CHANNELS: [ComplianceChannel; 10] = [
    ComplianceChannel::Call,
    ComplianceChannel::Sms,
    ComplianceChannel::Push,
    ComplianceChannel::Email,
    ComplianceChannel::WhatsApp,
    ComplianceChannel::Telegram,
    ComplianceChannel::Slack,
    ComplianceChannel::MicrosoftTeams,
    ComplianceChannel::Mattermost,
    ComplianceChannel::Webhook,
];

impl ComplianceChannel {
    /// Parses a stored channel name.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "Call" => Some(Self::Call),
            "SMS" => Some(Self::Sms),
            "Push" => Some(Self::Push),
            "Email" => Some(Self::Email),
            "WhatsApp" => Some(Self::WhatsApp),
            "Telegram" => Some(Self::Telegram),
            "Slack" => Some(Self::Slack),
            "MicrosoftTeams" => Some(Self::MicrosoftTeams),
            "Mattermost" => Some(Self::Mattermost),
            "Webhook" => Some(Self::Webhook),
            "CustomChannel" => Some(Self::CustomChannel),
            _ => None,
        }
    }

    /// Canonical wire string for this channel.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Call => "Call",
            Self::Sms => "SMS",
            Self::Push => "Push",
            Self::Email => "Email",
            Self::WhatsApp => "WhatsApp",
            Self::Telegram => "Telegram",
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "MicrosoftTeams",
            Self::Mattermost => "Mattermost",
            Self::Webhook => "Webhook",
            Self::CustomChannel => "CustomChannel",
        }
    }

    /// English display label used in server-rendered sentences.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Call => "Call",
            Self::Sms => "SMS",
            Self::Push => "Push notification",
            Self::Email => "Email",
            Self::WhatsApp => "WhatsApp",
            Self::Telegram => "Telegram",
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "Microsoft Teams",
            Self::Mattermost => "Mattermost",
            Self::Webhook => "Webhook",
            Self::CustomChannel => "Custom channel",
        }
    }

    /// Whether a method on this channel requires `isVerified = true`.
    pub const fn has_verification(self) -> bool {
        !matches!(self, Self::Webhook | Self::CustomChannel)
    }

    /// English sentence for a missing verified method (`METHOD_MISSING_SENTENCES`).
    pub const fn method_missing_sentence(self) -> &'static str {
        match self {
            Self::Email => "No verified email address configured for notifications",
            Self::Sms => "No verified phone number configured for SMS notifications",
            Self::Call => "No verified phone number configured for call notifications",
            Self::Push => "No verified push notification device configured",
            Self::WhatsApp => "No verified WhatsApp number configured for notifications",
            Self::Telegram => "No verified Telegram account configured for notifications",
            Self::Slack => "No verified Slack account configured for notifications",
            Self::MicrosoftTeams => {
                "No verified Microsoft Teams account configured for notifications"
            }
            Self::Mattermost => "No verified Mattermost account configured for notifications",
            Self::Webhook | Self::CustomChannel => "No webhook configured for notifications",
        }
    }

    /// Phrase describing an unusable target (`UNUSABLE_TARGETS`).
    pub const fn unusable_target(self) -> &'static str {
        match self {
            Self::Call => "an unverified phone number for calls",
            Self::Sms => "an unverified phone number for SMS",
            Self::Push => "an unverified push notification device",
            Self::Email => "an unverified email address",
            Self::WhatsApp => "an unverified WhatsApp number",
            Self::Telegram => "an unverified Telegram account",
            Self::Slack => "an unverified Slack account",
            Self::MicrosoftTeams => "an unverified Microsoft Teams account",
            Self::Mattermost => "an unverified Mattermost account",
            Self::Webhook | Self::CustomChannel => "a custom channel that is turned off",
        }
    }
}

/// Severity list scoping an on-call compliance rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeverityKind {
    /// Incident severities (`IncidentSeverity`).
    Incident,
    /// Alert severities (`AlertSeverity`).
    Alert,
}

impl SeverityKind {
    /// Wire string (`"Incident"` or `"Alert"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }
}

/// Metadata describing one of Node's 14 `ComplianceRuleType` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleDefinition {
    /// Member must own a verified method (or any webhook) on `channel`.
    Method(ComplianceChannel),
    /// Member must have on-call notification rules matching `notification_rule_type`.
    OnCall {
        /// Exact `UserNotificationRule.ruleType` string.
        notification_rule_type: &'static str,
        /// Severity catalog scoping this rule.
        severity_kind: SeverityKind,
        /// Subject used in English sentences (`"incident"`, `"alert"`, etc.).
        subject: &'static str,
    },
}

/// Looks up one of the 14 recognized `ComplianceRuleType` definitions.
pub fn rule_definition(rule_type: &str) -> Option<RuleDefinition> {
    match rule_type {
        "HasNotificationEmailMethod" => Some(RuleDefinition::Method(ComplianceChannel::Email)),
        "HasNotificationSMSMethod" => Some(RuleDefinition::Method(ComplianceChannel::Sms)),
        "HasNotificationCallMethod" => Some(RuleDefinition::Method(ComplianceChannel::Call)),
        "HasNotificationPushMethod" => Some(RuleDefinition::Method(ComplianceChannel::Push)),
        "HasNotificationWhatsAppMethod" => {
            Some(RuleDefinition::Method(ComplianceChannel::WhatsApp))
        }
        "HasNotificationTelegramMethod" => {
            Some(RuleDefinition::Method(ComplianceChannel::Telegram))
        }
        "HasNotificationSlackMethod" => Some(RuleDefinition::Method(ComplianceChannel::Slack)),
        "HasNotificationMicrosoftTeamsMethod" => {
            Some(RuleDefinition::Method(ComplianceChannel::MicrosoftTeams))
        }
        "HasNotificationMattermostMethod" => {
            Some(RuleDefinition::Method(ComplianceChannel::Mattermost))
        }
        "HasNotificationWebhookMethod" => Some(RuleDefinition::Method(ComplianceChannel::Webhook)),
        "HasIncidentOnCallRules" => Some(RuleDefinition::OnCall {
            notification_rule_type: "When incident on-call policy is executed",
            severity_kind: SeverityKind::Incident,
            subject: "incident",
        }),
        "HasAlertOnCallRules" => Some(RuleDefinition::OnCall {
            notification_rule_type: "When alert on-call policy is executed",
            severity_kind: SeverityKind::Alert,
            subject: "alert",
        }),
        "HasIncidentEpisodeOnCallRules" => Some(RuleDefinition::OnCall {
            notification_rule_type: "When incident episode on-call policy is executed",
            severity_kind: SeverityKind::Incident,
            subject: "incident episode",
        }),
        "HasAlertEpisodeOnCallRules" => Some(RuleDefinition::OnCall {
            notification_rule_type: "When alert episode on-call policy is executed",
            severity_kind: SeverityKind::Alert,
            subject: "alert episode",
        }),
        _ => None,
    }
}

/// Wire JSON for a severity referenced in a compliance rule or finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamComplianceSeverityJson {
    /// Severity UUID.
    pub id: String,
    /// Severity display name.
    pub name: String,
    /// Optional hex color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// Wire JSON for a structured rule-level warning (`TeamComplianceWarningJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamComplianceWarningJson {
    /// Warning kind (`unknownRuleType`, `severitiesDeleted`, etc.).
    pub kind: String,
    /// Channels switched off (`channelsSwitchedOff` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<Vec<String>>,
}

/// Wire JSON for a structured member compliance finding (`TeamComplianceFindingJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamComplianceFindingJson {
    /// Finding kind (`methodMissing`, `missingRules`, `noChannelRule`, etc.).
    pub kind: String,
    /// Channel name when the finding is channel-specific.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// Severities affected by this finding.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severities: Option<Vec<TeamComplianceSeverityJson>>,
}

/// Wire JSON for one compliance rule (`TeamComplianceRuleJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamComplianceRuleJson {
    /// `TeamComplianceSetting._id`.
    pub setting_id: String,
    /// Stored `ComplianceRuleType`.
    pub rule_type: String,
    /// Whether the rule is enabled.
    pub enabled: bool,
    /// Channels required by an on-call rule, in catalog order.
    pub notification_channels: Vec<String>,
    /// Channels skipped because no page can go out on them (e.g. `CustomChannel`).
    pub channels_not_checked: Vec<String>,
    /// `"Incident"`, `"Alert"`, or `null`.
    pub severity_kind: Option<String>,
    /// True when an on-call rule covers all severities of its kind.
    pub applies_to_all_severities: bool,
    /// Scoped severities in severity order (empty when `applies_to_all_severities`).
    pub severities: Vec<TeamComplianceSeverityJson>,
    /// Count of compliant accepted members for this rule.
    pub compliant_count: usize,
    /// Count of non-compliant accepted members for this rule.
    pub non_compliant_count: usize,
    /// Human-readable English warnings about the rule itself.
    pub warnings: Vec<String>,
    /// Structured warning details mirroring `warnings`.
    pub warning_details: Vec<TeamComplianceWarningJson>,
}

/// Wire JSON for one rule a member fails (`TeamComplianceIssueJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamComplianceIssueJson {
    /// `TeamComplianceSetting._id`.
    pub setting_id: String,
    /// Stored `ComplianceRuleType`.
    pub rule_type: String,
    /// English summary reason.
    pub reason: String,
    /// Structured findings mirroring `reason`.
    pub findings: Vec<TeamComplianceFindingJson>,
}

/// Wire JSON for one accepted team member's compliance status (`TeamMemberComplianceJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamMemberComplianceJson {
    /// Member `User._id`.
    pub user_id: String,
    /// Display name (falls back to email or `"Unknown User"`).
    pub user_name: String,
    /// Email address.
    pub user_email: String,
    /// Optional profile picture UUID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_profile_picture_id: Option<String>,
    /// True when the member passes every active enabled rule.
    pub is_compliant: bool,
    /// Failed rules with structured findings and reasons.
    pub non_compliant_rules: Vec<TeamComplianceIssueJson>,
}

/// Wire JSON returned by `GET /api/team/compliance-status/{teamId}` (`TeamComplianceStatusJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamComplianceStatusJson {
    /// Team UUID.
    pub team_id: String,
    /// Team name.
    pub team_name: String,
    /// RFC3339 timestamp when status was computed.
    pub evaluated_at: String,
    /// Every compliance rule on the team, in creation order.
    pub compliance_settings: Vec<TeamComplianceRuleJson>,
    /// Accepted team members and their compliance results.
    pub user_compliance_statuses: Vec<TeamMemberComplianceJson>,
    /// Count of pending invited members not yet on the roster.
    pub invited_member_count: usize,
}

/// Project-level notification channel switches (`Project.enable*Notifications`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ProjectChannelSwitches {
    /// `Project.enableCallNotifications`.
    pub call: bool,
    /// `Project.enableSmsNotifications`.
    pub sms: bool,
    /// `Project.enableWhatsAppNotifications`.
    pub whatsapp: bool,
    /// `Project.enableTelegramNotifications`.
    pub telegram: bool,
}

impl ProjectChannelSwitches {
    /// Returns whether `channel` is switched off at the project level.
    fn is_switched_off(self, channel: ComplianceChannel) -> bool {
        match channel {
            ComplianceChannel::Call => !self.call,
            ComplianceChannel::Sms => !self.sms,
            ComplianceChannel::WhatsApp => !self.whatsapp,
            ComplianceChannel::Telegram => !self.telegram,
            _ => false,
        }
    }
}

/// Availability of installation-wide custom notification channels.
#[derive(Debug, Clone, Default)]
pub struct CustomChannelAvailability {
    /// Whether the Enterprise license includes `CustomNotificationChannels`.
    pub is_active: bool,
    /// IDs of enabled `CustomNotificationChannel` rows.
    pub enabled_ids: HashSet<Uuid>,
}

/// Stored compliance rule row loaded from PostgreSQL.
#[derive(Debug, Clone)]
pub struct ComplianceRuleInput {
    /// `TeamComplianceSetting._id`.
    pub setting_id: Uuid,
    /// Stored `ruleType`.
    pub rule_type: String,
    /// Whether rule is enabled.
    pub enabled: bool,
    /// Raw channels from `notificationChannels` / `notificationChannel`.
    pub notification_channels: Vec<ComplianceChannel>,
    /// Scoped incident severities (already filtered to this project and sorted by `order`).
    pub incident_severities: Vec<TeamComplianceSeverityJson>,
    /// Scoped alert severities (already filtered to this project and sorted by `order`).
    pub alert_severities: Vec<TeamComplianceSeverityJson>,
    /// Whether `options.severitiesDeleted` is true.
    pub severities_deleted: bool,
}

/// Accepted team member input.
#[derive(Debug, Clone)]
pub struct ComplianceMemberInput {
    /// `User._id`.
    pub user_id: Uuid,
    /// User name (may be empty/none).
    pub name: Option<String>,
    /// User email.
    pub email: String,
    /// Optional profile picture UUID.
    pub profile_picture_id: Option<Uuid>,
}

/// Stored `UserNotificationRule` row loaded for evaluation.
#[derive(Debug, Clone)]
pub struct NotificationRuleInput {
    /// Owning `User._id`.
    pub user_id: Uuid,
    /// `ruleType`.
    pub rule_type: String,
    /// `incidentSeverityId`.
    pub incident_severity_id: Option<Uuid>,
    /// `alertSeverityId`.
    pub alert_severity_id: Option<Uuid>,
    /// `isOptOut === true`.
    pub is_opt_out: bool,
    /// Channel -> target method/custom-channel UUID.
    pub method_ids: HashMap<ComplianceChannel, Uuid>,
}

/// Stored per-channel notification method row (`_id -> (owner, is_verified)`).
#[derive(Debug, Clone, Copy)]
pub struct MethodRecord {
    /// Owning user ID.
    pub user_id: Option<Uuid>,
    /// Verified flag (`true` for webhooks).
    pub is_verified: bool,
}

/// Complete inputs to the pure team compliance evaluator.
#[derive(Debug, Clone)]
pub struct TeamComplianceInput {
    /// Team UUID.
    pub team_id: Uuid,
    /// Team name.
    pub team_name: String,
    /// Evaluation timestamp.
    pub evaluated_at: DateTime<Utc>,
    /// Count of pending invited members.
    pub invited_member_count: usize,
    /// All team compliance settings in creation order.
    pub rules: Vec<ComplianceRuleInput>,
    /// Accepted team members (deduplicated during evaluation).
    pub members: Vec<ComplianceMemberInput>,
    /// All project incident severities in `order` order.
    pub project_incident_severities: Vec<TeamComplianceSeverityJson>,
    /// All project alert severities in `order` order.
    pub project_alert_severities: Vec<TeamComplianceSeverityJson>,
    /// All `UserNotificationRule` rows for accepted members in this project.
    pub notification_rules: Vec<NotificationRuleInput>,
    /// All method rows per channel (`channel -> (method_id -> MethodRecord)`).
    pub methods_by_channel: HashMap<ComplianceChannel, HashMap<Uuid, MethodRecord>>,
    /// Project notification channel switches.
    pub project_switches: ProjectChannelSwitches,
    /// Installation custom channel availability.
    pub custom_channels: CustomChannelAvailability,
}

/// Normalizes a list of channels into deduplicated catalog order.
pub fn normalize_channels(channels: &[ComplianceChannel]) -> Vec<ComplianceChannel> {
    let set: HashSet<ComplianceChannel> = channels.iter().copied().collect();
    ALL_CHANNELS
        .into_iter()
        .filter(|ch| set.contains(ch))
        .collect()
}

fn join_severities(sevs: &[TeamComplianceSeverityJson]) -> String {
    sevs.iter()
        .map(|s| s.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn warning_text(warning: &TeamComplianceWarningJson) -> String {
    match warning.kind.as_str() {
        "unknownRuleType" => "This rule type is not recognised, so it is not checked.".to_string(),
        "severitiesDeleted" => "Every severity this rule was scoped to has been deleted, so it is paused. Edit it to choose new severities, or delete it.".to_string(),
        "customChannelsNotActive" => "Custom channels are a OneUptime Enterprise feature, and this server has no Enterprise license that includes them, so nothing is sent to a custom channel and members are not checked for one.".to_string(),
        "noCustomChannelOn" => "No custom channel is turned on, so nothing is sent to one and members are not checked for one. A server admin can turn one on in the Admin Dashboard, under Settings > Notifications > Custom Channels.".to_string(),
        "whatsAppSwitchedOff" => "WhatsApp is switched off for this project, so members cannot add a WhatsApp number to meet this rule. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.".to_string(),
        _ => {
            let labels: Vec<&str> = warning
                .channels
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .filter_map(|c| ComplianceChannel::parse(c).map(ComplianceChannel::label))
                .collect();
            if let [ch] = labels.as_slice() {
                format!("{ch} notifications are switched off for this project, so members will not be notified by {ch} even when they meet this rule. A Project Owner, a Billing Admin or someone with Manage Billing can turn them on in Project Settings > Notifications > Notification Channels.")
            } else {
                let joined = match labels.as_slice() {
                    [a, b] => format!("{a} and {b}"),
                    _ => {
                        let (last, rest) = labels
                            .split_last()
                            .map_or(("", &[][..]), |(l, r)| (*l, r));
                        format!("{}, and {last}", rest.join(", "))
                    }
                };
                format!("{joined} notifications are switched off for this project, so members will not be notified on these channels even when they meet this rule. A Project Owner, a Billing Admin or someone with Manage Billing can turn them on in Project Settings > Notifications > Notification Channels.")
            }
        }
    }
}

fn finding_sentence(finding: &TeamComplianceFindingJson, subject: &str) -> String {
    let channel = finding
        .channel
        .as_deref()
        .and_then(ComplianceChannel::parse);
    let sevs = join_severities(finding.severities.as_deref().unwrap_or(&[]));
    match finding.kind.as_str() {
        "methodMissing" => channel
            .map(ComplianceChannel::method_missing_sentence)
            .unwrap_or_default()
            .to_string(),
        "missingRules" => {
            format!("Missing notification rules for {subject} severities: {sevs}")
        }
        "noChannelRule" => {
            let label = channel.map(ComplianceChannel::label).unwrap_or_default();
            format!("No {label} rule for {subject} severities: {sevs}")
        }
        "unusableChannelRule" => {
            let label = channel.map(ComplianceChannel::label).unwrap_or_default();
            let target = channel
                .map(ComplianceChannel::unusable_target)
                .unwrap_or_default();
            format!("The {label} rule for {subject} severities {sevs} points at {target}")
        }
        "refusedChannelRule" => {
            let label = channel.map(ComplianceChannel::label).unwrap_or_default();
            format!("The {label} rule for {subject} severities {sevs} is never sent, because another notification method on it belongs to a different user")
        }
        _ => format!("Opted out of {subject} notifications for: {sevs}"),
    }
}

fn has_foreign_method(
    rule: &NotificationRuleInput,
    methods_by_channel: &HashMap<ComplianceChannel, HashMap<Uuid, MethodRecord>>,
) -> bool {
    METHOD_CHANNELS.into_iter().any(|ch| {
        rule.method_ids
            .get(&ch)
            .and_then(|mid| methods_by_channel.get(&ch).and_then(|m| m.get(mid)))
            .is_some_and(|rec| rec.user_id.is_some_and(|owner| owner != rule.user_id))
    })
}

fn method_is_usable(
    channel: ComplianceChannel,
    method_id: Uuid,
    user_id: Uuid,
    methods_by_channel: &HashMap<ComplianceChannel, HashMap<Uuid, MethodRecord>>,
    custom_channels: &CustomChannelAvailability,
) -> bool {
    if channel == ComplianceChannel::CustomChannel {
        return custom_channels.is_active && custom_channels.enabled_ids.contains(&method_id);
    }
    methods_by_channel
        .get(&channel)
        .and_then(|m| m.get(&method_id))
        .is_some_and(|rec| {
            rec.user_id == Some(user_id) && (!channel.has_verification() || rec.is_verified)
        })
}

fn rule_covers_any_channel(
    rule: &NotificationRuleInput,
    methods_by_channel: &HashMap<ComplianceChannel, HashMap<Uuid, MethodRecord>>,
    custom_channels: &CustomChannelAvailability,
) -> bool {
    if has_foreign_method(rule, methods_by_channel) {
        return false;
    }
    rule.method_ids.iter().any(|(&ch, &mid)| {
        method_is_usable(ch, mid, rule.user_id, methods_by_channel, custom_channels)
    })
}

fn build_rule_warnings(
    def: Option<RuleDefinition>,
    enabled: bool,
    severities_deleted: bool,
    channels: &[ComplianceChannel],
    channels_not_checked: &[ComplianceChannel],
    switches: ProjectChannelSwitches,
    custom_channels: &CustomChannelAvailability,
) -> Vec<TeamComplianceWarningJson> {
    let Some(def) = def else {
        return vec![TeamComplianceWarningJson {
            kind: "unknownRuleType".to_string(),
            channels: None,
        }];
    };
    if severities_deleted {
        return vec![TeamComplianceWarningJson {
            kind: "severitiesDeleted".to_string(),
            channels: None,
        }];
    }
    if !enabled {
        return Vec::new();
    }
    let mut warnings = Vec::new();
    let inspected: Vec<ComplianceChannel> = match def {
        RuleDefinition::Method(ch) => vec![ch],
        RuleDefinition::OnCall { .. } => channels.to_vec(),
    };
    let switched_off: Vec<ComplianceChannel> = normalize_channels(
        &inspected
            .into_iter()
            .filter(|&ch| switches.is_switched_off(ch))
            .collect::<Vec<_>>(),
    );
    let non_wa: Vec<String> = switched_off
        .iter()
        .copied()
        .filter(|&ch| ch != ComplianceChannel::WhatsApp)
        .map(|ch| ch.as_str().to_string())
        .collect();
    if !non_wa.is_empty() {
        warnings.push(TeamComplianceWarningJson {
            kind: "channelsSwitchedOff".to_string(),
            channels: Some(non_wa),
        });
    }
    if switched_off.contains(&ComplianceChannel::WhatsApp) {
        warnings.push(TeamComplianceWarningJson {
            kind: "whatsAppSwitchedOff".to_string(),
            channels: None,
        });
    }
    if channels_not_checked.contains(&ComplianceChannel::CustomChannel) {
        let kind = if !custom_channels.is_active {
            "customChannelsNotActive"
        } else {
            "noCustomChannelOn"
        };
        warnings.push(TeamComplianceWarningJson {
            kind: kind.to_string(),
            channels: None,
        });
    }
    warnings
}

/// Evaluates team compliance purely from pre-loaded data, returning Node's exact
/// `TeamComplianceStatusJSON`.
pub fn evaluate_team_compliance(input: &TeamComplianceInput) -> TeamComplianceStatusJson {
    // Index verified method owners per method channel.
    let mut verified_owners: HashMap<ComplianceChannel, HashSet<Uuid>> = HashMap::new();
    for ch in METHOD_CHANNELS {
        let mut owners = HashSet::new();
        if let Some(methods) = input.methods_by_channel.get(&ch) {
            for rec in methods.values() {
                if let Some(uid) = rec.user_id {
                    if !ch.has_verification() || rec.is_verified {
                        owners.insert(uid);
                    }
                }
            }
        }
        verified_owners.insert(ch, owners);
    }

    // Index notification rules by (user_id, rule_type, severity_id).
    let mut rules_by_key: HashMap<(Uuid, &str, String), Vec<&NotificationRuleInput>> =
        HashMap::new();
    for nr in &input.notification_rules {
        let sev_id = match nr.rule_type.as_str() {
            "When incident on-call policy is executed"
            | "When incident episode on-call policy is executed" => nr.incident_severity_id,
            "When alert on-call policy is executed"
            | "When alert episode on-call policy is executed" => nr.alert_severity_id,
            _ => None,
        };
        if let Some(sid) = sev_id {
            rules_by_key
                .entry((nr.user_id, nr.rule_type.as_str(), sid.to_string()))
                .or_default()
                .push(nr);
        }
    }

    // Deduplicate accepted members preserving order.
    let mut seen_members = HashSet::new();
    let members: Vec<&ComplianceMemberInput> = input
        .members
        .iter()
        .filter(|m| seen_members.insert(m.user_id))
        .collect();

    let custom_unavailable =
        !input.custom_channels.is_active || input.custom_channels.enabled_ids.is_empty();

    struct ResolvedRule<'a> {
        raw: &'a ComplianceRuleInput,
        def: Option<RuleDefinition>,
        channels: Vec<ComplianceChannel>,
        channels_not_checked: Vec<ComplianceChannel>,
        severities: Vec<TeamComplianceSeverityJson>,
        severities_deleted: bool,
        compliant_count: usize,
        non_compliant_count: usize,
    }

    let mut resolved: Vec<ResolvedRule<'_>> = input
        .rules
        .iter()
        .map(|raw| {
            let def = rule_definition(&raw.rule_type);
            let channels = match def {
                Some(RuleDefinition::OnCall { .. }) => {
                    normalize_channels(&raw.notification_channels)
                }
                _ => Vec::new(),
            };
            let channels_not_checked = if raw.enabled && custom_unavailable {
                channels
                    .iter()
                    .copied()
                    .filter(|&c| c == ComplianceChannel::CustomChannel)
                    .collect()
            } else {
                Vec::new()
            };
            let severities = match def {
                Some(RuleDefinition::OnCall {
                    severity_kind: SeverityKind::Incident,
                    ..
                }) => raw.incident_severities.clone(),
                Some(RuleDefinition::OnCall {
                    severity_kind: SeverityKind::Alert,
                    ..
                }) => raw.alert_severities.clone(),
                _ => Vec::new(),
            };
            let severities_deleted = raw.severities_deleted
                && matches!(def, Some(RuleDefinition::OnCall { .. }))
                && severities.is_empty();
            ResolvedRule {
                raw,
                def,
                channels,
                channels_not_checked,
                severities,
                severities_deleted,
                compliant_count: 0,
                non_compliant_count: 0,
            }
        })
        .collect();

    let mut user_statuses = Vec::with_capacity(members.len());

    for member in &members {
        let mut issues = Vec::new();
        for rule in &mut resolved {
            let Some(def) = rule.def else { continue };
            if !rule.raw.enabled || rule.severities_deleted {
                continue;
            }
            let checked_channels: Vec<ComplianceChannel> = rule
                .channels
                .iter()
                .copied()
                .filter(|c| !rule.channels_not_checked.contains(c))
                .collect();
            if !rule.channels.is_empty() && checked_channels.is_empty() {
                continue;
            }

            let findings: Vec<TeamComplianceFindingJson> = match def {
                RuleDefinition::Method(ch) => {
                    let ok = verified_owners
                        .get(&ch)
                        .is_some_and(|set| set.contains(&member.user_id));
                    if ok {
                        Vec::new()
                    } else {
                        vec![TeamComplianceFindingJson {
                            kind: "methodMissing".to_string(),
                            channel: Some(ch.as_str().to_string()),
                            severities: None,
                        }]
                    }
                }
                RuleDefinition::OnCall {
                    notification_rule_type,
                    severity_kind,
                    ..
                } => {
                    let scope: &[TeamComplianceSeverityJson] = if !rule.severities.is_empty() {
                        &rule.severities
                    } else {
                        match severity_kind {
                            SeverityKind::Incident => &input.project_incident_severities,
                            SeverityKind::Alert => &input.project_alert_severities,
                        }
                    };
                    if checked_channels.is_empty() {
                        // Any channel: covered when member has ANY usable rule OR opt-out for severity.
                        let missing: Vec<TeamComplianceSeverityJson> = scope
                            .iter()
                            .filter(|sev| {
                                let rows = rules_by_key
                                    .get(&(member.user_id, notification_rule_type, sev.id.clone()))
                                    .map(Vec::as_slice)
                                    .unwrap_or(&[]);
                                !rows.iter().any(|r| {
                                    r.is_opt_out
                                        || rule_covers_any_channel(
                                            r,
                                            &input.methods_by_channel,
                                            &input.custom_channels,
                                        )
                                })
                            })
                            .map(|s| TeamComplianceSeverityJson {
                                id: s.id.clone(),
                                name: s.name.clone(),
                                color: None,
                            })
                            .collect();
                        if missing.is_empty() {
                            Vec::new()
                        } else {
                            vec![TeamComplianceFindingJson {
                                kind: "missingRules".to_string(),
                                channel: None,
                                severities: Some(missing),
                            }]
                        }
                    } else {
                        // Channel-specific on-call rule: member must have usable rule on EACH channel.
                        let mut out = Vec::new();
                        let mut opted_out_ids = HashSet::new();
                        for &ch in &checked_channels {
                            let mut missing = Vec::new();
                            let mut unusable = Vec::new();
                            let mut refused = Vec::new();
                            for sev in scope {
                                let rows = rules_by_key
                                    .get(&(member.user_id, notification_rule_type, sev.id.clone()))
                                    .map(Vec::as_slice)
                                    .unwrap_or(&[]);
                                let mut covered = false;
                                let mut broken = false;
                                let mut has_refused = false;
                                let mut has_opt_out = false;
                                for row in rows {
                                    if row.is_opt_out {
                                        has_opt_out = true;
                                        continue;
                                    }
                                    let Some(&mid) = row.method_ids.get(&ch) else {
                                        continue;
                                    };
                                    if method_is_usable(
                                        ch,
                                        mid,
                                        member.user_id,
                                        &input.methods_by_channel,
                                        &input.custom_channels,
                                    ) {
                                        if !has_foreign_method(row, &input.methods_by_channel) {
                                            covered = true;
                                            break;
                                        }
                                        has_refused = true;
                                    } else if ch != ComplianceChannel::Webhook {
                                        broken = true;
                                    }
                                }
                                if covered {
                                    continue;
                                }
                                let item = TeamComplianceSeverityJson {
                                    id: sev.id.clone(),
                                    name: sev.name.clone(),
                                    color: None,
                                };
                                if broken {
                                    unusable.push(item);
                                } else if has_refused {
                                    refused.push(item);
                                } else if has_opt_out {
                                    opted_out_ids.insert(sev.id.clone());
                                } else {
                                    missing.push(item);
                                }
                            }
                            if !missing.is_empty() {
                                out.push(TeamComplianceFindingJson {
                                    kind: "noChannelRule".to_string(),
                                    channel: Some(ch.as_str().to_string()),
                                    severities: Some(missing),
                                });
                            }
                            if !unusable.is_empty() {
                                out.push(TeamComplianceFindingJson {
                                    kind: "unusableChannelRule".to_string(),
                                    channel: Some(ch.as_str().to_string()),
                                    severities: Some(unusable),
                                });
                            }
                            if !refused.is_empty() {
                                out.push(TeamComplianceFindingJson {
                                    kind: "refusedChannelRule".to_string(),
                                    channel: Some(ch.as_str().to_string()),
                                    severities: Some(refused),
                                });
                            }
                        }
                        if !opted_out_ids.is_empty() {
                            let opted: Vec<TeamComplianceSeverityJson> = scope
                                .iter()
                                .filter(|s| opted_out_ids.contains(&s.id))
                                .map(|s| TeamComplianceSeverityJson {
                                    id: s.id.clone(),
                                    name: s.name.clone(),
                                    color: None,
                                })
                                .collect();
                            out.push(TeamComplianceFindingJson {
                                kind: "optedOut".to_string(),
                                channel: None,
                                severities: Some(opted),
                            });
                        }
                        out
                    }
                }
            };

            if findings.is_empty() {
                rule.compliant_count += 1;
            } else {
                rule.non_compliant_count += 1;
                let subject = match def {
                    RuleDefinition::OnCall { subject, .. } => subject,
                    RuleDefinition::Method(_) => "",
                };
                let reason = findings
                    .iter()
                    .map(|f| finding_sentence(f, subject))
                    .collect::<Vec<_>>()
                    .join(". ");
                issues.push(TeamComplianceIssueJson {
                    setting_id: rule.raw.setting_id.to_string(),
                    rule_type: rule.raw.rule_type.clone(),
                    reason,
                    findings,
                });
            }
        }

        let user_name = member
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| (!member.email.is_empty()).then_some(member.email.as_str()))
            .unwrap_or("Unknown User")
            .to_string();
        user_statuses.push(TeamMemberComplianceJson {
            user_id: member.user_id.to_string(),
            user_name,
            user_email: member.email.clone(),
            user_profile_picture_id: member.profile_picture_id.map(|id| id.to_string()),
            is_compliant: issues.is_empty(),
            non_compliant_rules: issues,
        });
    }

    let compliance_settings = resolved
        .into_iter()
        .map(|rule| {
            let warning_details = build_rule_warnings(
                rule.def,
                rule.raw.enabled,
                rule.severities_deleted,
                &rule.channels,
                &rule.channels_not_checked,
                input.project_switches,
                &input.custom_channels,
            );
            let warnings = warning_details.iter().map(warning_text).collect();
            let severity_kind = match rule.def {
                Some(RuleDefinition::OnCall { severity_kind, .. }) => {
                    Some(severity_kind.as_str().to_string())
                }
                _ => None,
            };
            let applies_to_all_severities =
                severity_kind.is_some() && rule.severities.is_empty() && !rule.severities_deleted;
            TeamComplianceRuleJson {
                setting_id: rule.raw.setting_id.to_string(),
                rule_type: rule.raw.rule_type.clone(),
                enabled: rule.raw.enabled,
                notification_channels: rule
                    .channels
                    .iter()
                    .map(|c| c.as_str().to_string())
                    .collect(),
                channels_not_checked: rule
                    .channels_not_checked
                    .iter()
                    .map(|c| c.as_str().to_string())
                    .collect(),
                severity_kind,
                applies_to_all_severities,
                severities: rule.severities,
                compliant_count: rule.compliant_count,
                non_compliant_count: rule.non_compliant_count,
                warnings,
                warning_details,
            }
        })
        .collect();

    TeamComplianceStatusJson {
        team_id: input.team_id.to_string(),
        team_name: if input.team_name.trim().is_empty() {
            "Unknown Team".to_string()
        } else {
            input.team_name.clone()
        },
        evaluated_at: input
            .evaluated_at
            .to_rfc3339_opts(SecondsFormat::Millis, true),
        compliance_settings,
        user_compliance_statuses: user_statuses,
        invited_member_count: input.invited_member_count,
    }
}

fn parse_stored_channels(
    channels_json: Option<&Value>,
    legacy_channel: Option<&str>,
) -> Vec<ComplianceChannel> {
    let mut out = Vec::new();
    if let Some(arr) = channels_json.and_then(Value::as_array) {
        for item in arr {
            if let Some(ch) = item.as_str().and_then(ComplianceChannel::parse) {
                out.push(ch);
            }
        }
    }
    if out.is_empty() {
        if let Some(ch) = legacy_channel.and_then(ComplianceChannel::parse) {
            out.push(ch);
        }
    }
    normalize_channels(&out)
}

async fn load_verified_methods_table(
    pool: &PgPool,
    sql: &'static str,
    project_id: Uuid,
) -> Result<HashMap<Uuid, MethodRecord>, sqlx::Error> {
    let rows: Vec<(Uuid, Option<Uuid>, bool)> =
        sqlx::query_as(sql).bind(project_id).fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(|(id, user_id, is_verified)| {
            (
                id,
                MethodRecord {
                    user_id,
                    is_verified,
                },
            )
        })
        .collect())
}

/// Loads all compliance data for `(team_id, project_id)` from PostgreSQL and evaluates it.
/// Returns `Ok(None)` when the team does not exist or belongs to another project.
pub async fn evaluate_team_compliance_pg(
    pool: &PgPool,
    team_id: Uuid,
    project_id: Uuid,
    custom_channels_active: bool,
) -> Result<Option<TeamComplianceStatusJson>, sqlx::Error> {
    let team_name: Option<String> = sqlx::query_scalar(
        r#"SELECT name FROM "Team"
           WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(team_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(team_name) = team_name else {
        return Ok(None);
    };

    type MemberRow = (Uuid, Option<String>, String, Option<Uuid>);
    let member_rows: Vec<MemberRow> = sqlx::query_as(
        r#"SELECT u._id, u.name, u.email, u."profilePictureId"
           FROM "TeamMember" tm
           JOIN "User" u ON u._id = tm."userId" AND u."deletedAt" IS NULL
           WHERE tm."teamId" = $1 AND tm."projectId" = $2
             AND tm."hasAcceptedInvitation" = true AND tm."deletedAt" IS NULL
           ORDER BY tm."createdAt" ASC, tm._id ASC"#,
    )
    .bind(team_id)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let members: Vec<ComplianceMemberInput> = member_rows
        .into_iter()
        .map(
            |(user_id, name, email, profile_picture_id)| ComplianceMemberInput {
                user_id,
                name,
                email,
                profile_picture_id,
            },
        )
        .collect();

    let invited_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember"
           WHERE "teamId" = $1 AND "projectId" = $2
             AND "hasAcceptedInvitation" = false AND "deletedAt" IS NULL"#,
    )
    .bind(team_id)
    .bind(project_id)
    .fetch_one(pool)
    .await?;

    type RuleRow = (
        Uuid,
        String,
        bool,
        Option<Value>,
        Option<String>,
        Option<Value>,
    );
    let rule_rows: Vec<RuleRow> = sqlx::query_as(
        r#"SELECT _id, "ruleType", enabled, "notificationChannels", "notificationChannel", options
           FROM "TeamComplianceSetting"
           WHERE "teamId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, _id ASC"#,
    )
    .bind(team_id)
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    let mut inc_sev_by_rule: HashMap<Uuid, Vec<TeamComplianceSeverityJson>> = HashMap::new();
    let inc_join: Vec<(Uuid, Uuid, String, String)> = sqlx::query_as(
        r#"SELECT j."teamComplianceSettingId", s._id, s.name, s.color
           FROM "TeamComplianceSettingIncidentSeverity" j
           JOIN "TeamComplianceSetting" r ON r._id = j."teamComplianceSettingId"
             AND r."teamId" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL
           JOIN "IncidentSeverity" s ON s._id = j."incidentSeverityId"
             AND s."projectId" = $2 AND s."deletedAt" IS NULL
           ORDER BY s."order" ASC, s._id ASC"#,
    )
    .bind(team_id)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for (rid, sid, name, color) in inc_join {
        inc_sev_by_rule
            .entry(rid)
            .or_default()
            .push(TeamComplianceSeverityJson {
                id: sid.to_string(),
                name,
                color: Some(color),
            });
    }

    let mut alert_sev_by_rule: HashMap<Uuid, Vec<TeamComplianceSeverityJson>> = HashMap::new();
    let alert_join: Vec<(Uuid, Uuid, String, String)> = sqlx::query_as(
        r#"SELECT j."teamComplianceSettingId", s._id, s.name, s.color
           FROM "TeamComplianceSettingAlertSeverity" j
           JOIN "TeamComplianceSetting" r ON r._id = j."teamComplianceSettingId"
             AND r."teamId" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL
           JOIN "AlertSeverity" s ON s._id = j."alertSeverityId"
             AND s."projectId" = $2 AND s."deletedAt" IS NULL
           ORDER BY s."order" ASC, s._id ASC"#,
    )
    .bind(team_id)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for (rid, sid, name, color) in alert_join {
        alert_sev_by_rule
            .entry(rid)
            .or_default()
            .push(TeamComplianceSeverityJson {
                id: sid.to_string(),
                name,
                color: Some(color),
            });
    }

    let rules: Vec<ComplianceRuleInput> = rule_rows
        .into_iter()
        .map(
            |(setting_id, rule_type, enabled, channels_json, legacy_ch, options)| {
                let severities_deleted = options
                    .as_ref()
                    .and_then(|o| o.get("severitiesDeleted"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                ComplianceRuleInput {
                    setting_id,
                    rule_type,
                    enabled,
                    notification_channels: parse_stored_channels(
                        channels_json.as_ref(),
                        legacy_ch.as_deref(),
                    ),
                    incident_severities: inc_sev_by_rule.remove(&setting_id).unwrap_or_default(),
                    alert_severities: alert_sev_by_rule.remove(&setting_id).unwrap_or_default(),
                    severities_deleted,
                }
            },
        )
        .collect();

    let project_incident_severities: Vec<TeamComplianceSeverityJson> =
        sqlx::query_as::<_, (Uuid, String, String)>(
            r#"SELECT _id, name, color FROM "IncidentSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, _id ASC"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|(id, name, color)| TeamComplianceSeverityJson {
            id: id.to_string(),
            name,
            color: Some(color),
        })
        .collect();

    let project_alert_severities: Vec<TeamComplianceSeverityJson> =
        sqlx::query_as::<_, (Uuid, String, String)>(
            r#"SELECT _id, name, color FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, _id ASC"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|(id, name, color)| TeamComplianceSeverityJson {
            id: id.to_string(),
            name,
            color: Some(color),
        })
        .collect();

    let switches_row: Option<(bool, bool, bool, bool)> = sqlx::query_as(
        r#"SELECT "enableCallNotifications", "enableSmsNotifications",
                  "enableWhatsAppNotifications", "enableTelegramNotifications"
           FROM "Project"
           WHERE _id = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let project_switches = switches_row
        .map(|(call, sms, whatsapp, telegram)| ProjectChannelSwitches {
            call,
            sms,
            whatsapp,
            telegram,
        })
        .unwrap_or_default();

    let enabled_custom_ids: HashSet<Uuid> = if custom_channels_active {
        sqlx::query_scalar::<_, Uuid>(
            r#"SELECT _id FROM "CustomNotificationChannel"
               WHERE "isEnabled" = true AND "deletedAt" IS NULL"#,
        )
        .fetch_all(pool)
        .await?
        .into_iter()
        .collect()
    } else {
        HashSet::new()
    };

    const METHOD_QUERIES: [(ComplianceChannel, &str); 10] = [
        (
            ComplianceChannel::Call,
            r#"SELECT _id, "userId", "isVerified" FROM "UserCall" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        ),
        (
            ComplianceChannel::Sms,
            r#"SELECT _id, "userId", "isVerified" FROM "UserSMS" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        ),
        (
            ComplianceChannel::Push,
            r#"SELECT _id, "userId", "isVerified" FROM "UserPush" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        ),
        (
            ComplianceChannel::Email,
            r#"SELECT _id, "userId", "isVerified" FROM "UserEmail" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        ),
        (
            ComplianceChannel::WhatsApp,
            r#"SELECT _id, "userId", "isVerified" FROM "UserWhatsApp" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        ),
        (
            ComplianceChannel::Telegram,
            r#"SELECT _id, "userId", "isVerified" FROM "UserTelegram" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        ),
        (
            ComplianceChannel::Slack,
            r#"SELECT _id, "userId", "isVerified" FROM "UserSlack" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        ),
        (
            ComplianceChannel::MicrosoftTeams,
            r#"SELECT _id, "userId", "isVerified" FROM "UserMicrosoftTeams" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        ),
        (
            ComplianceChannel::Mattermost,
            r#"SELECT _id, "userId", "isVerified" FROM "UserMattermost" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        ),
        (
            ComplianceChannel::Webhook,
            r#"SELECT _id, "userId", true AS "isVerified" FROM "UserWebhook" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        ),
    ];
    let mut methods_by_channel = HashMap::new();
    for (ch, sql) in METHOD_QUERIES {
        methods_by_channel.insert(
            ch,
            load_verified_methods_table(pool, sql, project_id).await?,
        );
    }

    type NrRow = (
        Uuid,
        String,
        Option<Uuid>,
        Option<Uuid>,
        Option<bool>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
    );
    let nr_rows: Vec<NrRow> = sqlx::query_as(
        r#"SELECT "userId", "ruleType", "incidentSeverityId", "alertSeverityId", "isOptOut",
                  "userCallId", "userSmsId", "userPushId", "userEmailId",
                  "userWhatsAppId", "userTelegramId", "userSlackId",
                  "userMicrosoftTeamsId", "userMattermostId", "userWebhookId",
                  "customNotificationChannelId"
           FROM "UserNotificationRule"
           WHERE "projectId" = $1 AND "userId" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    let notification_rules: Vec<NotificationRuleInput> = nr_rows
        .into_iter()
        .map(
            |(
                user_id,
                rule_type,
                incident_severity_id,
                alert_severity_id,
                is_opt_out,
                call,
                sms,
                push,
                email,
                whatsapp,
                telegram,
                slack,
                teams,
                mattermost,
                webhook,
                custom,
            )| {
                let mut method_ids = HashMap::new();
                for (ch, id) in [
                    (ComplianceChannel::Call, call),
                    (ComplianceChannel::Sms, sms),
                    (ComplianceChannel::Push, push),
                    (ComplianceChannel::Email, email),
                    (ComplianceChannel::WhatsApp, whatsapp),
                    (ComplianceChannel::Telegram, telegram),
                    (ComplianceChannel::Slack, slack),
                    (ComplianceChannel::MicrosoftTeams, teams),
                    (ComplianceChannel::Mattermost, mattermost),
                    (ComplianceChannel::Webhook, webhook),
                    (ComplianceChannel::CustomChannel, custom),
                ] {
                    if let Some(mid) = id {
                        method_ids.insert(ch, mid);
                    }
                }
                NotificationRuleInput {
                    user_id,
                    rule_type,
                    incident_severity_id,
                    alert_severity_id,
                    is_opt_out: is_opt_out == Some(true),
                    method_ids,
                }
            },
        )
        .collect();

    Ok(Some(evaluate_team_compliance(&TeamComplianceInput {
        team_id,
        team_name,
        evaluated_at: Utc::now(),
        invited_member_count: usize::try_from(invited_count).unwrap_or(0),
        rules,
        members,
        project_incident_severities,
        project_alert_severities,
        notification_rules,
        methods_by_channel,
        project_switches,
        custom_channels: CustomChannelAvailability {
            is_active: custom_channels_active,
            enabled_ids: enabled_custom_ids,
        },
    })))
}
