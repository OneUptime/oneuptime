//! `set_how_to_reach_me` (Node's `SetupLadderTools`, `PagingLadder`, `PagingLadderDefault`, and
//! `PagingLadderService`, #6820, #7454): saves how pages reach the signed-in person across every
//! active severity for all four on-call rule kinds (incidents, incident episodes, alerts, alert
//! episodes), keeping archived severities and custom channels intact.

use std::collections::{HashMap, HashSet, VecDeque};

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, CreateBy, DbError, DeleteBy, InteractionProps, UpdateBy};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::cards::{ActionCard, LinePart};
use super::reads::{
    allow_unverified_admin_phone_notifications, row_flag, row_id, test_page_offer, TestPageTarget,
    LIMIT_PER_PROJECT,
};
use super::words::{list, term_in_sentence, CardWords, PluralTemplate, Sentence};
use super::{ActionFailure, ActionResult, Prepared, SetupAction, SetupActionContext, SetupRefusal};

/// The tool's name (`SET_HOW_TO_REACH_ME_TOOL_NAME`).
pub const SET_HOW_TO_REACH_ME: &str = "set_how_to_reach_me";

/// Where it runs in a plan (`SETUP_PLAN_ORDER.howToReachMe`).
const PLAN_ORDER: u32 = 15;

/// Longest wait a ladder step accepts in minutes (`MAX_PAGING_LADDER_WAIT_IN_MINUTES`: 24h).
pub const MAX_PAGING_LADDER_WAIT_IN_MINUTES: i64 = 24 * 60;

/// Maximum number of steps in a default/chat ladder (`MAX_PAGING_LADDER_DEFAULT_STEPS`).
const MAX_PAGING_LADDER_DEFAULT_STEPS: usize = 20;

/// Default push notification level on a new push rule (`DEFAULT_PUSH_NOTIFICATION_LEVEL`).
const DEFAULT_PUSH_NOTIFICATION_LEVEL: &str = "Critical";

/// Default repeat interval on a notification rule (`NO_NOTIFICATION_REPEAT`).
const NO_NOTIFICATION_REPEAT: i64 = 0;

/// How to Reach Me Dashboard route (`HOW_TO_REACH_ME_DASHBOARD_PATH`).
const HOW_TO_REACH_ME_DASHBOARD_PATH: &str = "/dashboard/:projectId/user-settings/on-call-rules";

/// How to Reach Me page title (`HOW_TO_REACH_ME_TITLE`).
const HOW_TO_REACH_ME_TITLE: &str = "How to Reach Me";

const DESCRIPTION: &str = "Set how pages reach the person asking - 'text me, then call me after five minutes' - as their How to Reach Me ladder: each step a way to be reached and a wait, for every incident and alert at every severity. Each way is mapped to the person's own methods of it that a page reaches: the ones they have verified and, only on a self-hosted server set to page them before they are verified (never on OneUptime Cloud), an SMS or call number an admin added for them that they have not verified yet - the result names any way that goes to one, so never say they are all verified. A way with no such method is left out, and the card says where to add it: never ask for or add a phone number or the app. Only the person's own ladder. Propose it beside set_up_paging when the person says how they want to be reached. It always shows the person an approval card, in every mode.";

const TITLE: &str = "Set how pages reach you";
const REACH_AT_ONCE_LINE: &str = "At once: {{methods}}.";
const REACH_AFTER_LINE: PluralTemplate = PluralTemplate {
    one: "After {{count}} minute: {{methods}}.",
    other: "After {{count}} minutes: {{methods}}.",
};
const REACH_LEFT_OUT_LINE: &str =
    "Left out until you verify one in Notification Methods: {{methods}}.";
const REACH_REPLACES_LINE: &str =
    "This replaces how pages reach you now, for every incident and alert at every severity.";

const CARD_REACH_AT_ONCE: &str = "At once: {{methods}}";
const CARD_REACH_AFTER: PluralTemplate = PluralTemplate {
    one: "After {{count}} minute: {{methods}}",
    other: "After {{count}} minutes: {{methods}}",
};

const CITATION_SAVED: &str = "Saved How to Reach Me";

const NOTHING_ASKED: &str = "Nothing proposed: say how to reach the person, a step at a time - by sms, call, push, email, whatsapp, telegram, slack, microsoft_teams, mattermost or webhook, each with afterMinutes (0 for at once) - and propose it again.";

const ALREADY_THE_LADDER: &str =
    "Nothing proposed: pages already reach the person exactly this way. Say so in one sentence.";

const METHOD_NOT_USABLE_MESSAGE: &str = "A step names a notification method that is not verified, or is not theirs in this project. Verify it in Notification Methods, or choose another method, then save.";

/// The 4 on-call rule types managed by the paging ladder (`LADDER_RULE_TYPES`).
const LADDER_RULE_TYPES: &[(&str, &str)] = &[
    (
        "When incident on-call policy is executed",
        "incidentSeverityId",
    ),
    (
        "When incident episode on-call policy is executed",
        "incidentSeverityId",
    ),
    ("When alert on-call policy is executed", "alertSeverityId"),
    (
        "When alert episode on-call policy is executed",
        "alertSeverityId",
    ),
];

/// Every channel a page can go out by (`OnCallPageChannel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OnCallPageChannel {
    /// Phone call (`userCallId`).
    Call,
    /// SMS (`userSmsId`).
    Sms,
    /// WhatsApp (`userWhatsAppId`).
    WhatsApp,
    /// Telegram (`userTelegramId`).
    Telegram,
    /// Push notification (`userPushId`).
    Push,
    /// Email (`userEmailId`).
    Email,
    /// Slack (`userSlackId`).
    Slack,
    /// Microsoft Teams (`userMicrosoftTeamsId`).
    MicrosoftTeams,
    /// Mattermost (`userMattermostId`).
    Mattermost,
    /// Webhook (`userWebhookId`).
    Webhook,
    /// Custom notification channel (`customNotificationChannelId`).
    CustomChannel,
}

/// Channels in the exact order `ON_CALL_PAGE_CHANNELS` reads rule columns.
const CHANNELS_IN_COLUMN_ORDER: &[OnCallPageChannel] = &[
    OnCallPageChannel::Call,
    OnCallPageChannel::Sms,
    OnCallPageChannel::WhatsApp,
    OnCallPageChannel::Telegram,
    OnCallPageChannel::Push,
    OnCallPageChannel::Email,
    OnCallPageChannel::Slack,
    OnCallPageChannel::MicrosoftTeams,
    OnCallPageChannel::Mattermost,
    OnCallPageChannel::Webhook,
    OnCallPageChannel::CustomChannel,
];

impl OnCallPageChannel {
    /// Parses the tool argument word (`LADDER_CHANNELS_BY_WORD`).
    pub fn from_arg_word(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "sms" => Some(Self::Sms),
            "call" => Some(Self::Call),
            "push" => Some(Self::Push),
            "email" => Some(Self::Email),
            "whatsapp" => Some(Self::WhatsApp),
            "telegram" => Some(Self::Telegram),
            "slack" => Some(Self::Slack),
            "microsoft_teams" => Some(Self::MicrosoftTeams),
            "mattermost" => Some(Self::Mattermost),
            "webhook" => Some(Self::Webhook),
            _ => None,
        }
    }

    /// The tool argument word for this channel (`toArgumentSteps`).
    pub fn arg_word(self) -> &'static str {
        match self {
            Self::Sms => "sms",
            Self::Call => "call",
            Self::Push => "push",
            Self::Email => "email",
            Self::WhatsApp => "whatsapp",
            Self::Telegram => "telegram",
            Self::Slack => "slack",
            Self::MicrosoftTeams => "microsoft_teams",
            Self::Mattermost => "mattermost",
            Self::Webhook => "webhook",
            Self::CustomChannel => "custom_channel",
        }
    }

    /// The `UserNotificationRule` column that points at a method of this channel.
    pub fn column(self) -> &'static str {
        match self {
            Self::Call => "userCallId",
            Self::Sms => "userSmsId",
            Self::WhatsApp => "userWhatsAppId",
            Self::Telegram => "userTelegramId",
            Self::Push => "userPushId",
            Self::Email => "userEmailId",
            Self::Slack => "userSlackId",
            Self::MicrosoftTeams => "userMicrosoftTeamsId",
            Self::Mattermost => "userMattermostId",
            Self::Webhook => "userWebhookId",
            Self::CustomChannel => "customNotificationChannelId",
        }
    }

    /// The channel for a `UserNotificationRule` method column (`getChannelForPagingMethodColumn`).
    pub fn from_column(column: &str) -> Option<Self> {
        CHANNELS_IN_COLUMN_ORDER
            .iter()
            .copied()
            .find(|channel| channel.column() == column)
    }

    /// Channel name in English sentences (`getOnCallPageChannelName`).
    pub fn english_name(self) -> &'static str {
        match self {
            Self::Call => "phone call",
            Self::Sms => "SMS",
            Self::WhatsApp => "WhatsApp",
            Self::Telegram => "Telegram",
            Self::Push => "push notification",
            Self::Email => "email",
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "Microsoft Teams",
            Self::Mattermost => "Mattermost",
            Self::Webhook => "webhook",
            Self::CustomChannel => "custom channel",
        }
    }

    /// Translatable term for action cards (`AI_ACTION_CHANNEL_TERMS`).
    pub fn card_term(self) -> &'static str {
        match self {
            Self::Call => "Phone call",
            Self::Sms => "SMS",
            Self::WhatsApp => "WhatsApp",
            Self::Telegram => "Telegram",
            Self::Push => "Push notification",
            Self::Email => "Email",
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "Microsoft Teams",
            Self::Mattermost => "Mattermost",
            Self::Webhook => "Webhook",
            Self::CustomChannel => "Custom channel",
        }
    }

    /// Tie-break order at equal wait (`GENTLEST_FIRST`).
    pub fn gentleness_rank(self) -> usize {
        match self {
            Self::Push => 0,
            Self::Email => 1,
            Self::Slack => 2,
            Self::MicrosoftTeams => 3,
            Self::Mattermost => 4,
            Self::Telegram => 5,
            Self::WhatsApp => 6,
            Self::Sms => 7,
            Self::Call => 8,
            Self::Webhook => 9,
            Self::CustomChannel => 10,
        }
    }

    /// Whether this channel may appear in a default/chat ladder (`PAGING_LADDER_DEFAULT_CHANNELS`).
    pub fn is_default_channel(self) -> bool {
        self != Self::CustomChannel
    }
}

/// Owned method table metadata (`OWNED_METHOD_TABLES`).
struct OwnedMethodTable {
    table: &'static str,
    column: &'static str,
    channel: OnCallPageChannel,
    has_verification: bool,
    admin_unverified_allowed: bool,
}

const OWNED_METHOD_TABLES: &[OwnedMethodTable] = &[
    OwnedMethodTable {
        table: "UserEmail",
        column: "userEmailId",
        channel: OnCallPageChannel::Email,
        has_verification: true,
        admin_unverified_allowed: false,
    },
    OwnedMethodTable {
        table: "UserSMS",
        column: "userSmsId",
        channel: OnCallPageChannel::Sms,
        has_verification: true,
        admin_unverified_allowed: true,
    },
    OwnedMethodTable {
        table: "UserCall",
        column: "userCallId",
        channel: OnCallPageChannel::Call,
        has_verification: true,
        admin_unverified_allowed: true,
    },
    OwnedMethodTable {
        table: "UserPush",
        column: "userPushId",
        channel: OnCallPageChannel::Push,
        has_verification: true,
        admin_unverified_allowed: false,
    },
    OwnedMethodTable {
        table: "UserWhatsApp",
        column: "userWhatsAppId",
        channel: OnCallPageChannel::WhatsApp,
        has_verification: true,
        admin_unverified_allowed: false,
    },
    OwnedMethodTable {
        table: "UserTelegram",
        column: "userTelegramId",
        channel: OnCallPageChannel::Telegram,
        has_verification: true,
        admin_unverified_allowed: false,
    },
    OwnedMethodTable {
        table: "UserSlack",
        column: "userSlackId",
        channel: OnCallPageChannel::Slack,
        has_verification: true,
        admin_unverified_allowed: false,
    },
    OwnedMethodTable {
        table: "UserMicrosoftTeams",
        column: "userMicrosoftTeamsId",
        channel: OnCallPageChannel::MicrosoftTeams,
        has_verification: true,
        admin_unverified_allowed: false,
    },
    OwnedMethodTable {
        table: "UserMattermost",
        column: "userMattermostId",
        channel: OnCallPageChannel::Mattermost,
        has_verification: true,
        admin_unverified_allowed: false,
    },
    OwnedMethodTable {
        table: "UserWebhook",
        column: "userWebhookId",
        channel: OnCallPageChannel::Webhook,
        has_verification: false,
        admin_unverified_allowed: false,
    },
];

/// A usable notification method belonging to a user in a project (`PagingLadderMethodReference`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsableMethod {
    /// Column name on `UserNotificationRule` (e.g. `"userSmsId"`).
    pub method_column: &'static str,
    /// Channel kind.
    pub channel: OnCallPageChannel,
    /// Row UUID string.
    pub method_id: String,
    /// True when the method is an admin-added phone number usable before verification (#12627).
    pub is_usable_unverified: bool,
}

impl UsableMethod {
    fn method_key(&self) -> String {
        format!("{}:{}", self.method_column, self.method_id)
    }
}

/// Reads every owned notification method a page can reach for `user_id` in `ctx.project_id`
/// (`PagingLadderService.getUsableMethods`).
pub async fn read_usable_methods(
    ctx: &SetupActionContext,
    user_id: Uuid,
) -> Result<Vec<UsableMethod>, DbError> {
    let allow_unverified_admin_phone = allow_unverified_admin_phone_notifications(ctx).await;
    let mut methods = Vec::new();

    for spec in OWNED_METHOD_TABLES {
        let Some(table) = find_table(spec.table) else {
            continue;
        };
        let read_whole = spec.admin_unverified_allowed && allow_unverified_admin_phone;
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        query.insert("userId".to_string(), json!(user_id.to_string()));
        if spec.has_verification && !read_whole {
            query.insert("isVerified".to_string(), json!(true));
        }
        let mut select = Map::new();
        select.insert("_id".to_string(), json!(true));
        if read_whole {
            select.insert("isVerified".to_string(), json!(true));
            select.insert("isAddedByAdmin".to_string(), json!(true));
        }
        let found = ctx
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await?;

        for row in found.rows {
            let is_verified = row_flag(&row, "isVerified");
            let is_added_by_admin = row_flag(&row, "isAddedByAdmin");
            if read_whole && !(is_verified || is_added_by_admin) {
                continue;
            }
            let Some(id) = row_id(&row, "_id") else {
                continue;
            };
            methods.push(UsableMethod {
                method_column: spec.column,
                channel: spec.channel,
                method_id: id.to_string(),
                is_usable_unverified: read_whole && !is_verified,
            });
        }
    }

    Ok(methods)
}

/// One step of a default/chat ladder: a channel and a wait (`PagingLadderDefaultStep`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultLadderStep {
    /// Channel kind.
    pub channel: OnCallPageChannel,
    /// Minutes after the page starts (0..=1440).
    pub notify_after_minutes: i64,
    /// Optional push notification level (`Critical` / `Standard`).
    pub push_notification_level: Option<String>,
    /// Optional repeat interval for push.
    pub repeat_every_minutes: Option<i64>,
}

/// One concrete step pointing at a specific method row (`PagingLadderStep`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagingLadderStep {
    /// Rule column (`userSmsId`, `userPushId`, `customNotificationChannelId`, ...).
    pub method_column: &'static str,
    /// Method UUID string.
    pub method_id: String,
    /// Minutes after the page starts (0..=1440).
    pub notify_after_minutes: i64,
    /// Push notification level (set only on `userPushId`).
    pub push_notification_level: Option<String>,
    /// Push repeat interval (set only on `userPushId`).
    pub repeat_every_minutes: Option<i64>,
}

impl PagingLadderStep {
    fn normalized(&self) -> Self {
        let mut out = Self {
            method_column: self.method_column,
            method_id: self.method_id.trim().to_string(),
            notify_after_minutes: self.notify_after_minutes.max(0),
            push_notification_level: None,
            repeat_every_minutes: None,
        };
        if self.method_column == "userPushId" {
            out.push_notification_level = Some(
                self.push_notification_level
                    .as_deref()
                    .filter(|lvl| matches!(*lvl, "Critical" | "Standard"))
                    .unwrap_or(DEFAULT_PUSH_NOTIFICATION_LEVEL)
                    .to_string(),
            );
            out.repeat_every_minutes = Some(
                self.repeat_every_minutes
                    .filter(|r| *r > 0)
                    .unwrap_or(NO_NOTIFICATION_REPEAT),
            );
        }
        out
    }

    fn method_key(&self) -> String {
        format!("{}:{}", self.method_column, self.method_id.trim())
    }

    fn method_and_wait_key(&self) -> String {
        format!("{}@{}", self.method_key(), self.notify_after_minutes.max(0))
    }

    fn step_key(&self) -> String {
        let norm = self.normalized();
        format!(
            "{}|{}|{}",
            norm.method_and_wait_key(),
            norm.push_notification_level.as_deref().unwrap_or(""),
            norm.repeat_every_minutes
                .map(|v| v.to_string())
                .unwrap_or_default()
        )
    }
}

fn compare_ladder_steps(a: &PagingLadderStep, b: &PagingLadderStep) -> std::cmp::Ordering {
    let by_wait = a
        .notify_after_minutes
        .max(0)
        .cmp(&b.notify_after_minutes.max(0));
    if by_wait != std::cmp::Ordering::Equal {
        return by_wait;
    }
    let rank_a = OnCallPageChannel::from_column(a.method_column)
        .map_or(usize::MAX, OnCallPageChannel::gentleness_rank);
    let rank_b = OnCallPageChannel::from_column(b.method_column)
        .map_or(usize::MAX, OnCallPageChannel::gentleness_rank);
    let by_channel = rank_a.cmp(&rank_b);
    if by_channel != std::cmp::Ordering::Equal {
        return by_channel;
    }
    a.method_id.trim().cmp(b.method_id.trim())
}

fn normalize_ladder_steps(steps: &[PagingLadderStep]) -> Vec<PagingLadderStep> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for step in steps {
        if OnCallPageChannel::from_column(step.method_column).is_none() {
            continue;
        }
        let candidate = step.normalized();
        if candidate.method_id.is_empty() {
            continue;
        }
        let key = candidate.method_and_wait_key();
        if !seen.insert(key) {
            continue;
        }
        out.push(candidate);
    }
    out.sort_by(compare_ladder_steps);
    out
}

/// Normalizes and orders default steps (`readPagingLadderDefault`).
pub fn normalize_default_steps(steps: &[DefaultLadderStep]) -> Vec<DefaultLadderStep> {
    let as_ladder: Vec<PagingLadderStep> = steps
        .iter()
        .filter(|s| {
            s.channel.is_default_channel()
                && (0..=MAX_PAGING_LADDER_WAIT_IN_MINUTES).contains(&s.notify_after_minutes)
        })
        .map(|s| PagingLadderStep {
            method_column: s.channel.column(),
            method_id: s.channel.arg_word().to_string(),
            notify_after_minutes: s.notify_after_minutes,
            push_notification_level: (s.channel == OnCallPageChannel::Push)
                .then(|| s.push_notification_level.clone())
                .flatten(),
            repeat_every_minutes: (s.channel == OnCallPageChannel::Push)
                .then_some(s.repeat_every_minutes)
                .flatten(),
        })
        .collect();

    normalize_ladder_steps(&as_ladder)
        .into_iter()
        .filter_map(|step| {
            let channel = OnCallPageChannel::from_column(step.method_column)?;
            if !channel.is_default_channel() {
                return None;
            }
            Some(DefaultLadderStep {
                channel,
                notify_after_minutes: step.notify_after_minutes,
                push_notification_level: (channel == OnCallPageChannel::Push)
                    .then_some(step.push_notification_level)
                    .flatten(),
                repeat_every_minutes: (channel == OnCallPageChannel::Push)
                    .then_some(step.repeat_every_minutes)
                    .flatten(),
            })
        })
        .take(MAX_PAGING_LADDER_DEFAULT_STEPS)
        .collect()
}

/// Parses `steps` from tool arguments (`readLadderSteps`).
pub fn read_ladder_steps(args: &Map<String, Value>) -> Vec<DefaultLadderStep> {
    let Some(items) = args.get("steps").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut raw = Vec::new();
    for entry in items.iter().take(MAX_PAGING_LADDER_DEFAULT_STEPS) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(word) = obj.get("by").and_then(Value::as_str) else {
            continue;
        };
        let Some(channel) = OnCallPageChannel::from_arg_word(word) else {
            continue;
        };
        let asked = match obj.get("afterMinutes") {
            None | Some(Value::Null) => 0.0,
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
            Some(_) => f64::NAN,
        };
        let minutes = if asked.is_finite() {
            (asked.round() as i64).clamp(0, MAX_PAGING_LADDER_WAIT_IN_MINUTES)
        } else {
            0
        };
        raw.push(DefaultLadderStep {
            channel,
            notify_after_minutes: minutes,
            push_notification_level: None,
            repeat_every_minutes: None,
        });
    }
    normalize_default_steps(&raw)
}

fn to_argument_steps(steps: &[DefaultLadderStep]) -> Value {
    Value::Array(
        steps
            .iter()
            .map(|step| {
                json!({
                    "by": step.channel.arg_word(),
                    "afterMinutes": step.notify_after_minutes
                })
            })
            .collect(),
    )
}

/// One card of the paging grid (`PagingLadderCell`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LadderCell {
    /// What its rules are for (`UserNotificationRule.ruleType`).
    pub rule_type: &'static str,
    /// The rule column that names its severity.
    pub severity_column: &'static str,
    /// Severity UUID string.
    pub severity_id: String,
    /// Whether its severity is archived: such a card is never written.
    pub is_archived: bool,
}

impl LadderCell {
    fn key(&self) -> String {
        format!("{}|{}", self.rule_type, self.severity_id)
    }
}

/// One `UserNotificationRule` row as the ladder reads it.
#[derive(Debug, Clone)]
pub struct RuleRow {
    /// Row UUID string.
    pub id: String,
    /// What the rule is for (`ruleType`).
    pub rule_type: String,
    /// The incident severity it is for.
    pub incident_severity_id: Option<String>,
    /// The alert severity it is for.
    pub alert_severity_id: Option<String>,
    /// Minutes after the page starts.
    pub notify_after_minutes: i64,
    /// Whether it says not to page at all.
    pub is_opt_out: bool,
    /// How a push of it sounds.
    pub push_notification_level: Option<String>,
    /// How often a push of it repeats.
    pub repeat_every_minutes: Option<i64>,
    /// The column that names its method.
    pub method_column: Option<&'static str>,
    /// Method UUID string.
    pub method_id: Option<String>,
}

impl RuleRow {
    fn cell_key(&self) -> Option<String> {
        for (rule_type, sev_col) in LADDER_RULE_TYPES {
            if self.rule_type == *rule_type {
                let sev_id = if *sev_col == "incidentSeverityId" {
                    self.incident_severity_id.as_deref()
                } else {
                    self.alert_severity_id.as_deref()
                }?;
                if sev_id.is_empty() {
                    return None;
                }
                return Some(format!("{rule_type}|{sev_id}"));
            }
        }
        None
    }

    fn step(&self) -> Option<PagingLadderStep> {
        if self.is_opt_out {
            return None;
        }
        let col = self.method_column?;
        let id = self.method_id.as_deref().filter(|s| !s.is_empty())?;
        Some(
            PagingLadderStep {
                method_column: col,
                method_id: id.to_string(),
                notify_after_minutes: self.notify_after_minutes.max(0),
                push_notification_level: self.push_notification_level.clone(),
                repeat_every_minutes: self.repeat_every_minutes,
            }
            .normalized(),
        )
    }
}

async fn read_cells(ctx: &SetupActionContext) -> Result<Vec<LadderCell>, DbError> {
    let Some(inc_table) = find_table("IncidentSeverity") else {
        return Ok(Vec::new());
    };
    let Some(alert_table) = find_table("AlertSeverity") else {
        return Ok(Vec::new());
    };
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let select: Map<String, Value> =
        serde_json::from_value(json!({ "_id": true, "name": true, "isArchived": true }))
            .unwrap_or_default();
    let sort: Map<String, Value> =
        serde_json::from_value(json!({ "order": "ASC" })).unwrap_or_default();

    let root = InteractionProps::root();
    let (inc_rows, alert_rows) = tokio::try_join!(
        ctx.service.find_by(
            inc_table,
            query.clone(),
            Some(&select),
            Some(&sort),
            0,
            LIMIT_PER_PROJECT,
            &root,
            false,
        ),
        ctx.service.find_by(
            alert_table,
            query,
            Some(&select),
            Some(&sort),
            0,
            LIMIT_PER_PROJECT,
            &root,
            false,
        ),
    )?;

    let mut cells = Vec::new();
    for (rule_type, severity_column) in LADDER_RULE_TYPES {
        let rows = if *severity_column == "incidentSeverityId" {
            &inc_rows.rows
        } else {
            &alert_rows.rows
        };
        for row in rows {
            let Some(sev_id) = row_id(row, "_id") else {
                continue;
            };
            cells.push(LadderCell {
                rule_type,
                severity_column,
                severity_id: sev_id.to_string(),
                is_archived: row_flag(row, "isArchived"),
            });
        }
    }
    Ok(cells)
}

async fn read_rules(ctx: &SetupActionContext, user_id: Uuid) -> Result<Vec<RuleRow>, DbError> {
    let Some(table) = find_table("UserNotificationRule") else {
        return Ok(Vec::new());
    };
    let select: Map<String, Value> = serde_json::from_value(json!({
        "_id": true,
        "userId": true,
        "projectId": true,
        "ruleType": true,
        "incidentSeverityId": true,
        "alertSeverityId": true,
        "notifyAfterMinutes": true,
        "isOptOut": true,
        "pushNotificationLevel": true,
        "repeatEveryMinutes": true,
        "userEmailId": true,
        "userSmsId": true,
        "userCallId": true,
        "userPushId": true,
        "userWhatsAppId": true,
        "userTelegramId": true,
        "userSlackId": true,
        "userMicrosoftTeamsId": true,
        "userMattermostId": true,
        "userWebhookId": true,
        "customNotificationChannelId": true
    }))
    .unwrap_or_default();

    let mut out = Vec::new();
    for (rule_type, _) in LADDER_RULE_TYPES {
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        query.insert("userId".to_string(), json!(user_id.to_string()));
        query.insert("ruleType".to_string(), json!(rule_type));
        let found = ctx
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await?;
        for row in found.rows {
            let Some(id) = row_id(&row, "_id") else {
                continue;
            };
            let (method_column, method_id) = CHANNELS_IN_COLUMN_ORDER
                .iter()
                .find_map(|ch| {
                    let col = ch.column();
                    row_id(&row, col).map(|mid| (Some(col), Some(mid.to_string())))
                })
                .unwrap_or((None, None));
            let notify_after = row
                .get("notifyAfterMinutes")
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_f64().map(|f| f.round() as i64))
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
                })
                .unwrap_or(0)
                .max(0);
            let repeat_every = row.get("repeatEveryMinutes").and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_f64().map(|f| f.round() as i64))
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
            });
            out.push(RuleRow {
                id: id.to_string(),
                rule_type: row
                    .get("ruleType")
                    .and_then(Value::as_str)
                    .unwrap_or(rule_type)
                    .to_string(),
                incident_severity_id: row_id(&row, "incidentSeverityId").map(|u| u.to_string()),
                alert_severity_id: row_id(&row, "alertSeverityId").map(|u| u.to_string()),
                notify_after_minutes: notify_after,
                is_opt_out: row_flag(&row, "isOptOut"),
                push_notification_level: row
                    .get("pushNotificationLevel")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                repeat_every_minutes: repeat_every,
                method_column,
                method_id,
            });
        }
    }
    Ok(out)
}

/// Reads the person's current majority ladder across live cells (`readPagingLadder`).
pub fn read_paging_ladder(cells: &[LadderCell], rules: &[RuleRow]) -> Vec<PagingLadderStep> {
    let mut rules_by_cell: HashMap<String, Vec<&RuleRow>> = HashMap::new();
    for rule in rules {
        if let Some(key) = rule.cell_key() {
            rules_by_cell.entry(key).or_default().push(rule);
        }
    }

    // Preserve first-seen insertion order so ties go to the first live card in grid order.
    let mut order: Vec<String> = Vec::new();
    let mut counts: HashMap<String, (usize, Vec<PagingLadderStep>)> = HashMap::new();

    for cell in cells.iter().filter(|c| !c.is_archived) {
        let cell_rules = rules_by_cell
            .get(&cell.key())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let raw_steps: Vec<PagingLadderStep> = cell_rules.iter().filter_map(|r| r.step()).collect();
        let steps = normalize_ladder_steps(&raw_steps);
        if steps.is_empty() {
            continue;
        }
        let sig = steps
            .iter()
            .map(PagingLadderStep::step_key)
            .collect::<Vec<_>>()
            .join(",");
        if let Some((count, _)) = counts.get_mut(&sig) {
            *count += 1;
        } else {
            order.push(sig.clone());
            counts.insert(sig, (1, steps));
        }
    }

    let mut best_count = 0usize;
    let mut ladder = Vec::new();
    for sig in order {
        if let Some((count, steps)) = counts.remove(&sig) {
            if count > best_count {
                best_count = count;
                ladder = steps;
            }
        }
    }
    ladder
}

/// Mapped ladder from default/chat steps (`PagingLadderFromDefault`).
#[derive(Debug, Clone, Default)]
struct FromDefault {
    steps: Vec<PagingLadderStep>,
    applied_steps: Vec<DefaultLadderStep>,
    left_out_channels: Vec<OnCallPageChannel>,
    kept_steps: Vec<PagingLadderStep>,
}

/// Maps requested channel steps onto the person's usable methods (`getPagingLadderFromDefault`).
fn map_ladder_from_default(
    default_steps: &[DefaultLadderStep],
    methods: &[UsableMethod],
    current_steps: &[PagingLadderStep],
) -> FromDefault {
    let normalized = normalize_default_steps(default_steps);
    let mut by_channel: HashMap<OnCallPageChannel, Vec<&UsableMethod>> = HashMap::new();
    let mut verified_keys: HashSet<String> = HashSet::new();

    for method in methods {
        if method.method_column == "customNotificationChannelId"
            || OnCallPageChannel::from_column(method.method_column).is_none()
            || method.method_id.trim().is_empty()
        {
            continue;
        }
        let key = method.method_key();
        if !verified_keys.insert(key) {
            continue;
        }
        by_channel.entry(method.channel).or_default().push(method);
    }

    let mut mapped = Vec::new();
    let mut applied_steps = Vec::new();
    let mut left_out_channels = Vec::new();

    for step in &normalized {
        let Some(ch_methods) = by_channel.get(&step.channel) else {
            if !left_out_channels.contains(&step.channel) {
                left_out_channels.push(step.channel);
            }
            continue;
        };
        applied_steps.push(step.clone());
        for method in ch_methods {
            mapped.push(PagingLadderStep {
                method_column: method.method_column,
                method_id: method.method_id.clone(),
                notify_after_minutes: step.notify_after_minutes,
                push_notification_level: (method.method_column == "userPushId")
                    .then(|| step.push_notification_level.clone())
                    .flatten(),
                repeat_every_minutes: (method.method_column == "userPushId")
                    .then_some(step.repeat_every_minutes)
                    .flatten(),
            });
        }
    }

    if applied_steps.is_empty() {
        return FromDefault {
            steps: Vec::new(),
            applied_steps: Vec::new(),
            left_out_channels,
            kept_steps: Vec::new(),
        };
    }

    let mut default_channels = Vec::new();
    for step in &normalized {
        if !default_channels.contains(&step.channel) {
            default_channels.push(step.channel);
        }
    }

    let kept_raw: Vec<PagingLadderStep> = current_steps
        .iter()
        .filter(|step| {
            if step.method_column == "customNotificationChannelId" {
                return true;
            }
            if left_out_channels.is_empty() {
                return false;
            }
            let ch = OnCallPageChannel::from_column(step.method_column);
            ch.is_some_and(|c| !default_channels.contains(&c))
                && verified_keys.contains(&step.method_key())
        })
        .cloned()
        .collect();
    let kept_steps = normalize_ladder_steps(&kept_raw);

    let mut combined = mapped;
    combined.extend(kept_steps.iter().cloned());
    let steps = normalize_ladder_steps(&combined);

    FromDefault {
        steps,
        applied_steps,
        left_out_channels,
        kept_steps,
    }
}

fn is_same_paging_ladder(first: &[PagingLadderStep], second: &[PagingLadderStep]) -> bool {
    let sig = |steps: &[PagingLadderStep]| -> String {
        normalize_ladder_steps(steps)
            .iter()
            .map(PagingLadderStep::step_key)
            .collect::<Vec<_>>()
            .join(",")
    };
    sig(first) == sig(second)
}

fn unverified_ladder_channels(
    methods: &[UsableMethod],
    from_default: &FromDefault,
) -> Vec<OnCallPageChannel> {
    let unverified_keys: HashSet<String> = methods
        .iter()
        .filter(|m| m.is_usable_unverified)
        .map(UsableMethod::method_key)
        .collect();
    let mut channels = Vec::new();
    for step in &from_default.steps {
        let Some(channel) = OnCallPageChannel::from_column(step.method_column) else {
            continue;
        };
        if unverified_keys.contains(&step.method_key())
            && !channels.contains(&channel)
            && from_default
                .applied_steps
                .iter()
                .any(|a| a.channel == channel)
        {
            channels.push(channel);
        }
    }
    channels
}

struct LadderPlan {
    from_default: FromDefault,
    current: Vec<PagingLadderStep>,
    unverified_channels: Vec<OnCallPageChannel>,
}

async fn plan_ladder(
    ctx: &SetupActionContext,
    user_id: Uuid,
    asked: &[DefaultLadderStep],
) -> Result<LadderPlan, DbError> {
    let (methods, cells, rules) = tokio::try_join!(
        read_usable_methods(ctx, user_id),
        read_cells(ctx),
        read_rules(ctx, user_id),
    )?;
    let current = read_paging_ladder(&cells, &rules);
    let from_default = map_ladder_from_default(asked, &methods, &current);
    let unverified_channels = unverified_ladder_channels(&methods, &from_default);
    Ok(LadderPlan {
        from_default,
        current,
        unverified_channels,
    })
}

/// Planned writes to bring every live cell to the ladder (`PagingLadderPlan`).
#[derive(Debug, Default)]
pub struct SavePlan {
    /// Steps no rule pages yet.
    pub create: Vec<RuleToCreate>,
    /// Rules that page a step's method at another wait, or another way.
    pub update: Vec<RuleToUpdate>,
    /// Rules of no step, by their ids.
    pub delete: Vec<String>,
    /// How many rules already page their step.
    pub unchanged_count: usize,
}

/// A rule that is missing (`PagingLadderRuleToCreate`).
#[derive(Debug)]
pub struct RuleToCreate {
    /// What the rule is for (`ruleType`).
    pub rule_type: &'static str,
    /// The column that names its severity.
    pub severity_column: &'static str,
    /// Severity UUID string.
    pub severity_id: String,
    /// The column that names its method.
    pub method_column: &'static str,
    /// Method UUID string.
    pub method_id: String,
    /// Minutes after the page starts.
    pub notify_after_minutes: i64,
    /// How a push sounds; `None` for anything but a push.
    pub push_notification_level: Option<String>,
    /// How often a push repeats; 0 for never.
    pub repeat_every_minutes: i64,
}

/// A rule to change in place, and what of it (`PagingLadderRuleUpdate`).
#[derive(Debug)]
pub struct RuleToUpdate {
    /// Row UUID string.
    pub id: String,
    /// Its new wait.
    pub notify_after_minutes: Option<i64>,
    /// How a push of it sounds now.
    pub push_notification_level: Option<String>,
    /// How often a push of it repeats now.
    pub repeat_every_minutes: Option<i64>,
}

/// What to write so that every live card holds `steps` and nothing else, in which a rule that
/// already pages a step stays the same row (`planPagingLadderSave`).
pub fn plan_save(cells: &[LadderCell], rules: &[RuleRow], steps: &[PagingLadderStep]) -> SavePlan {
    // Each step after the keys it is found by.
    let ladder: Vec<(String, String, PagingLadderStep)> = normalize_ladder_steps(steps)
        .into_iter()
        .map(|step| (step.step_key(), step.method_key(), step))
        .collect();
    let mut plan = SavePlan::default();
    let mut rules_by_cell: HashMap<String, Vec<&RuleRow>> = HashMap::new();
    for rule in rules {
        if rule.id.is_empty() {
            continue;
        }
        if let Some(key) = rule.cell_key() {
            rules_by_cell.entry(key).or_default().push(rule);
        }
    }

    for cell in cells.iter().filter(|c| !c.is_archived) {
        let cell_rules = rules_by_cell.get(&cell.key()).cloned().unwrap_or_default();
        let paged: Vec<Option<PagingLadderStep>> = cell_rules.iter().map(|r| r.step()).collect();
        let mut is_left = vec![true; cell_rules.len()];

        // 1. Exact matches stay: of each step, which the ladder has once, the first rule.
        let mut by_step: HashMap<String, usize> = HashMap::new();
        for (idx, step) in paged.iter().enumerate() {
            if let Some(step) = step {
                by_step.entry(step.step_key()).or_insert(idx);
            }
        }
        let mut missing = Vec::new();
        for (step_key, method_key, step) in &ladder {
            if let Some(&idx) = by_step.get(step_key) {
                is_left[idx] = false;
                plan.unchanged_count += 1;
            } else {
                missing.push((step, method_key));
            }
        }

        // 2. Same method at another wait or push settings is updated in place.
        let mut by_method: HashMap<String, VecDeque<(usize, &PagingLadderStep)>> = HashMap::new();
        for (idx, step) in paged.iter().enumerate() {
            if let Some(step) = step.as_ref().filter(|_| is_left[idx]) {
                by_method
                    .entry(step.method_key())
                    .or_default()
                    .push_back((idx, step));
            }
        }
        let mut to_create = Vec::new();
        for (step, method_key) in missing {
            let found = by_method.get_mut(method_key).and_then(VecDeque::pop_front);
            let Some((idx, rule_step)) = found else {
                to_create.push(step);
                continue;
            };
            is_left[idx] = false;
            let mut upd = RuleToUpdate {
                id: cell_rules[idx].id.clone(),
                notify_after_minutes: None,
                push_notification_level: None,
                repeat_every_minutes: None,
            };
            if rule_step.notify_after_minutes != step.notify_after_minutes {
                upd.notify_after_minutes = Some(step.notify_after_minutes);
            }
            if step.method_column == "userPushId" {
                if rule_step.push_notification_level != step.push_notification_level {
                    upd.push_notification_level = step.push_notification_level.clone();
                }
                if rule_step.repeat_every_minutes != step.repeat_every_minutes {
                    upd.repeat_every_minutes = step.repeat_every_minutes;
                }
            }
            plan.update.push(upd);
        }

        // 3. Leftover rules are deleted.
        let left = cell_rules
            .iter()
            .zip(is_left)
            .filter(|(_, is_left)| *is_left);
        plan.delete.extend(left.map(|(rule, _)| rule.id.clone()));

        // 4. Missing steps are created.
        for step in to_create {
            let norm = step.normalized();
            plan.create.push(RuleToCreate {
                rule_type: cell.rule_type,
                severity_column: cell.severity_column,
                severity_id: cell.severity_id.clone(),
                method_column: norm.method_column,
                method_id: norm.method_id,
                notify_after_minutes: norm.notify_after_minutes,
                push_notification_level: (norm.method_column == "userPushId").then(|| {
                    norm.push_notification_level
                        .unwrap_or_else(|| DEFAULT_PUSH_NOTIFICATION_LEVEL.to_string())
                }),
                repeat_every_minutes: norm.repeat_every_minutes.unwrap_or(NO_NOTIFICATION_REPEAT),
            });
        }
    }

    plan
}

struct SaveResult {
    created_count: usize,
    updated_count: usize,
    deleted_count: usize,
}

async fn apply_ladder(
    ctx: &SetupActionContext,
    target_user_id: Uuid,
    steps: &[PagingLadderStep],
) -> Result<SaveResult, ActionFailure> {
    let normalized = normalize_ladder_steps(steps);
    if normalized.is_empty() {
        return Err(ActionFailure::BadData(
            "A ladder needs at least one step. Add a way to reach you, then save.".to_string(),
        ));
    }

    // Verify all methods are usable in this project for this user (`assertMethodsAreUsable`).
    let usable = read_usable_methods(ctx, target_user_id).await?;
    let usable_keys: HashSet<String> = usable.iter().map(UsableMethod::method_key).collect();
    for step in &normalized {
        if step.method_column == "customNotificationChannelId" {
            let Ok(channel_uuid) = Uuid::parse_str(&step.method_id) else {
                return Err(ActionFailure::BadData(
                    METHOD_NOT_USABLE_MESSAGE.to_string(),
                ));
            };
            let exists: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                    SELECT 1 FROM "CustomNotificationChannel"
                    WHERE "_id" = $1 AND "deletedAt" IS NULL
                )"#,
            )
            .bind(channel_uuid)
            .fetch_one(&ctx.pool)
            .await
            .map_err(|err| ActionFailure::Failed(err.to_string()))?;
            if !exists {
                return Err(ActionFailure::BadData(
                    METHOD_NOT_USABLE_MESSAGE.to_string(),
                ));
            }
            continue;
        }
        if !usable_keys.contains(&step.method_key()) {
            return Err(ActionFailure::BadData(
                METHOD_NOT_USABLE_MESSAGE.to_string(),
            ));
        }
    }

    let (cells, rules) = tokio::try_join!(read_cells(ctx), read_rules(ctx, target_user_id))?;
    let plan = plan_save(&cells, &rules, &normalized);

    let rule_table = find_table("UserNotificationRule").ok_or_else(|| {
        ActionFailure::Failed("the UserNotificationRule table is not known".to_string())
    })?;

    // Creates first, then updates, then deletes — so the person is never left without a rule.
    for item in &plan.create {
        let mut data = Map::new();
        data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        data.insert("userId".to_string(), json!(target_user_id.to_string()));
        data.insert("ruleType".to_string(), json!(item.rule_type));
        data.insert(item.severity_column.to_string(), json!(item.severity_id));
        data.insert(item.method_column.to_string(), json!(item.method_id));
        data.insert(
            "notifyAfterMinutes".to_string(),
            json!(item.notify_after_minutes),
        );
        data.insert(
            "repeatEveryMinutes".to_string(),
            json!(item.repeat_every_minutes),
        );
        if let Some(ref level) = item.push_notification_level {
            data.insert("pushNotificationLevel".to_string(), json!(level));
        }
        if let Some(actor) = ctx.user_id() {
            data.insert("createdByUserId".to_string(), json!(actor.to_string()));
        }
        let create = CreateBy::new(data, InteractionProps::root());
        ctx.service.create_with(rule_table, create).await?;
    }

    for item in &plan.update {
        let mut data = Map::new();
        if let Some(wait) = item.notify_after_minutes {
            data.insert("notifyAfterMinutes".to_string(), json!(wait));
        }
        if let Some(ref level) = item.push_notification_level {
            data.insert("pushNotificationLevel".to_string(), json!(level));
        }
        if let Some(repeat) = item.repeat_every_minutes {
            data.insert("repeatEveryMinutes".to_string(), json!(repeat));
        }
        if data.is_empty() {
            continue;
        }
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(item.id));
        let update = UpdateBy::new(query, data, InteractionProps::root());
        ctx.service.update_by(rule_table, update).await?;
    }

    for rule_id in &plan.delete {
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(rule_id));
        let delete = DeleteBy::new(query, InteractionProps::root());
        ctx.service.delete_by(rule_table, delete).await?;
    }

    Ok(SaveResult {
        created_count: plan.create.len(),
        updated_count: plan.update.len(),
        deleted_count: plan.delete.len(),
    })
}

fn channel_sentence(channel: OnCallPageChannel) -> Sentence {
    Sentence::of(
        "{{name}}",
        vec![("name", term_in_sentence(channel.card_term()))],
    )
}

fn group_by_wait(steps: &[DefaultLadderStep]) -> Vec<(i64, Vec<OnCallPageChannel>)> {
    let mut sorted = steps.to_vec();
    sorted.sort_by_key(|s| s.notify_after_minutes);
    let mut groups: Vec<(i64, Vec<OnCallPageChannel>)> = Vec::new();
    for step in sorted {
        if let Some((minutes, channels)) = groups.last_mut() {
            if *minutes == step.notify_after_minutes {
                if !channels.contains(&step.channel) {
                    channels.push(step.channel);
                }
                continue;
            }
        }
        groups.push((step.notify_after_minutes, vec![step.channel]));
    }
    groups
}

fn describe_ladder_for_person(from_default: &FromDefault) -> Vec<Sentence> {
    let mut sentences: Vec<Sentence> = group_by_wait(&from_default.applied_steps)
        .into_iter()
        .map(|(minutes, channels)| {
            let methods = list(channels.into_iter().map(channel_sentence).collect());
            if minutes == 0 {
                Sentence::of(REACH_AT_ONCE_LINE, vec![("methods", methods)])
            } else {
                Sentence::counting(REACH_AFTER_LINE, minutes, vec![("methods", methods)])
            }
        })
        .collect();

    if !from_default.left_out_channels.is_empty() {
        sentences.push(Sentence::of(
            REACH_LEFT_OUT_LINE,
            vec![(
                "methods",
                list(
                    from_default
                        .left_out_channels
                        .iter()
                        .copied()
                        .map(channel_sentence)
                        .collect(),
                ),
            )],
        ));
    }

    if !from_default.applied_steps.is_empty() {
        sentences.push(Sentence::plain(REACH_REPLACES_LINE));
    }

    sentences
}

fn describe_ladder_on_card(steps: &[DefaultLadderStep]) -> Vec<LinePart> {
    group_by_wait(steps)
        .into_iter()
        .map(|(minutes, channels)| {
            let methods = list(channels.into_iter().map(channel_sentence).collect());
            LinePart::Sentence(if minutes == 0 {
                Sentence::of(CARD_REACH_AT_ONCE, vec![("methods", methods)])
            } else {
                Sentence::counting(CARD_REACH_AFTER, minutes, vec![("methods", methods)])
            })
        })
        .collect()
}

fn describe_ladder_in_english(steps: &[DefaultLadderStep]) -> String {
    group_by_wait(steps)
        .into_iter()
        .map(|(minutes, channels)| {
            let ways = channels
                .into_iter()
                .map(OnCallPageChannel::english_name)
                .collect::<Vec<_>>()
                .join(" and ");
            if minutes == 0 {
                format!("{ways} at once")
            } else {
                format!(
                    "{ways} after {minutes} minute{}",
                    if minutes == 1 { "" } else { "s" }
                )
            }
        })
        .collect::<Vec<_>>()
        .join(", then ")
}

fn describe_unverified_ways_for_model(channels: &[OnCallPageChannel]) -> String {
    if channels.is_empty() {
        return String::new();
    }
    let names: Vec<&str> = channels
        .iter()
        .copied()
        .map(OnCallPageChannel::english_name)
        .collect();
    if names.len() == 1 {
        format!(
            " Its {} goes to a number an admin added that the person has not verified yet: this server pages it before it is verified, and How to Reach Me marks it Unverified. Say so, never call it verified, and suggest they verify it in Notification Methods.",
            names[0]
        )
    } else {
        let head = names[..names.len() - 1].join(", ");
        let tail = names[names.len() - 1];
        format!(
            " Its {head} and {tail} go to numbers an admin added that the person has not verified yet: this server pages them before they are verified, and How to Reach Me marks them Unverified. Say so, never call them verified, and suggest they verify them in Notification Methods."
        )
    }
}

fn nothing_verified(channels: &[OnCallPageChannel]) -> String {
    let names = channels
        .iter()
        .copied()
        .map(OnCallPageChannel::english_name)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Nothing proposed: the person has verified no method of any way they asked to be reached ({names}), so no step would reach them. Ask AI never adds a phone number or the app: tell them to add and verify one in Notification Methods, end with that page's citation (find_dashboard_page \"Notification Methods\"), and offer to set this up again once it is verified."
    )
}

fn how_to_reach_me_page() -> Value {
    json!({
        "type": "DashboardPage",
        "params": {
            "path": HOW_TO_REACH_ME_DASHBOARD_PATH,
            "title": HOW_TO_REACH_ME_TITLE
        }
    })
}

/// Ask AI's `set_how_to_reach_me` setup action (`SetHowToReachMeTool`).
#[derive(Debug, Clone, Copy)]
pub struct SetHowToReachMe;

#[async_trait]
impl SetupAction for SetHowToReachMe {
    fn name(&self) -> &'static str {
        SET_HOW_TO_REACH_ME
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "steps": {
                    "type": "array",
                    "description": "The ladder, in order: [{ by: 'sms', afterMinutes: 0 }, { by: 'call', afterMinutes: 5 }] for 'text me, then call me after five minutes'. Ways that go together share a wait.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "by": {
                                "type": "string",
                                "enum": [
                                    "sms", "call", "push", "email", "whatsapp",
                                    "telegram", "slack", "microsoft_teams", "mattermost", "webhook"
                                ],
                                "description": "How: sms ('text me'), call ('phone me'), push ('notify my phone'), email, whatsapp, telegram, slack, microsoft_teams, mattermost, webhook."
                            },
                            "afterMinutes": {
                                "type": "number",
                                "description": "Minutes after the page starts, 0 to 1440. 0 (the default) is at once."
                            }
                        },
                        "required": ["by"]
                    }
                }
            },
            "required": ["steps"]
        })
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![vec!["CurrentUser"]]
    }

    fn products(&self) -> &'static [ProductKey] {
        &[]
    }

    fn plan_order(&self) -> u32 {
        PLAN_ORDER
    }

    fn title(&self, _args: &Map<String, Value>) -> Sentence {
        Sentence::plain(TITLE)
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        let asked = read_ladder_steps(&args);
        let mut prepared = args;
        prepared.insert("steps".to_string(), to_argument_steps(&asked));

        let Some(user_id) = ctx.user_id() else {
            return Prepared {
                arguments: prepared,
                words: CardWords::default(),
                not_run_without_approval: None,
            };
        };
        if asked.is_empty() {
            return Prepared {
                arguments: prepared,
                words: CardWords::default(),
                not_run_without_approval: None,
            };
        }

        match plan_ladder(ctx, user_id, &asked).await {
            Ok(plan) => Prepared {
                arguments: prepared,
                words: CardWords {
                    title: None,
                    description: describe_ladder_for_person(&plan.from_default),
                    named_arguments: Vec::new(),
                    described_arguments: vec!["steps".to_string()],
                    ..CardWords::default()
                },
                not_run_without_approval: None,
            },
            Err(_) => Prepared {
                arguments: prepared,
                words: CardWords::default(),
                not_run_without_approval: None,
            },
        }
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        let asked = read_ladder_steps(args);
        if asked.is_empty() {
            return Some(SetupRefusal::told(NOTHING_ASKED));
        }
        let user_id = ctx.user_id()?;
        if let Ok(plan) = plan_ladder(ctx, user_id, &asked).await {
            if plan.from_default.steps.is_empty() {
                return Some(SetupRefusal::told(nothing_verified(
                    &plan.from_default.left_out_channels,
                )));
            }
            if is_same_paging_ladder(&plan.from_default.steps, &plan.current) {
                return Some(SetupRefusal::told(ALREADY_THE_LADDER));
            }
        }
        None
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let asked = read_ladder_steps(args);
        if asked.is_empty() {
            return Err(ActionFailure::BadData(NOTHING_ASKED.to_string()));
        }
        let user_id = ctx.user_id().ok_or_else(|| {
            ActionFailure::BadData("Only a signed-in person sets how pages reach them.".to_string())
        })?;

        let plan = plan_ladder(ctx, user_id, &asked).await?;
        if plan.from_default.steps.is_empty() {
            return Err(ActionFailure::BadData(nothing_verified(
                &plan.from_default.left_out_channels,
            )));
        }

        let saved = apply_ladder(ctx, user_id, &plan.from_default.steps).await?;
        let applied = &plan.from_default.applied_steps;
        let left_out = &plan.from_default.left_out_channels;
        let kept_custom = plan
            .from_default
            .kept_steps
            .iter()
            .any(|step| step.method_column == "customNotificationChannelId");

        let left_out_clause = if left_out.is_empty() {
            String::new()
        } else {
            let names = left_out
                .iter()
                .copied()
                .map(OnCallPageChannel::english_name)
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                " Left out, because the person has no verified method of it yet: {names}. Tell them to add and verify one in Notification Methods, and end with that page's citation (find_dashboard_page \"Notification Methods\")."
            )
        };
        let custom_clause = if kept_custom {
            " Their custom channels' steps were kept."
        } else {
            ""
        };
        let text_for_llm = format!(
            "Saved how pages reach the person, as their How to Reach Me ladder: {}, for every incident and alert at every severity ({} rules added, {} changed, {} removed).{}{left_out_clause}{custom_clause} {}",
            describe_ladder_in_english(applied),
            saved.created_count,
            saved.updated_count,
            saved.deleted_count,
            describe_unverified_ways_for_model(&plan.unverified_channels),
            test_page_offer(ctx, TestPageTarget::SelfTarget),
        );

        let card = ActionCard {
            title: "How to Reach Me saved",
            heading: HOW_TO_REACH_ME_TITLE.to_string(),
            kind: "How to Reach Me",
            line: describe_ladder_on_card(applied),
            facts: None,
            link: Some(how_to_reach_me_page()),
            test_page: Some(json!({ "kind": "self" })),
        };

        Ok(ActionResult {
            text_for_llm,
            row_count: 1,
            citation: Sentence::plain(CITATION_SAVED),
            citation_target: Some(how_to_reach_me_page()),
            card: Some(card),
            record_seen: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn read_ladder_steps_orders_by_wait_then_gentlest_and_deduplicates() {
        let steps = read_ladder_steps(&obj(json!({
            "steps": [
                { "by": "call", "afterMinutes": 5 },
                { "by": "sms", "afterMinutes": 0 },
                { "by": "push", "afterMinutes": 0 },
                { "by": "SMS", "afterMinutes": 0 },
                { "by": "unknown", "afterMinutes": 1 }
            ]
        })));
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].channel, OnCallPageChannel::Push);
        assert_eq!(steps[0].notify_after_minutes, 0);
        assert_eq!(steps[1].channel, OnCallPageChannel::Sms);
        assert_eq!(steps[1].notify_after_minutes, 0);
        assert_eq!(steps[2].channel, OnCallPageChannel::Call);
        assert_eq!(steps[2].notify_after_minutes, 5);
        assert_eq!(
            describe_ladder_in_english(&steps),
            "push notification and SMS at once, then phone call after 5 minutes"
        );
    }

    #[test]
    fn map_ladder_from_default_keeps_custom_channels_and_reports_left_out() {
        let asked = read_ladder_steps(&obj(json!({
            "steps": [
                { "by": "sms", "afterMinutes": 0 },
                { "by": "call", "afterMinutes": 5 }
            ]
        })));
        let methods = vec![
            UsableMethod {
                method_column: "userSmsId",
                channel: OnCallPageChannel::Sms,
                method_id: "sms-1".to_string(),
                is_usable_unverified: false,
            },
            UsableMethod {
                method_column: "userEmailId",
                channel: OnCallPageChannel::Email,
                method_id: "email-1".to_string(),
                is_usable_unverified: false,
            },
        ];
        let current = vec![
            PagingLadderStep {
                method_column: "userEmailId",
                method_id: "email-1".to_string(),
                notify_after_minutes: 0,
                push_notification_level: None,
                repeat_every_minutes: None,
            },
            PagingLadderStep {
                method_column: "customNotificationChannelId",
                method_id: "custom-1".to_string(),
                notify_after_minutes: 0,
                push_notification_level: None,
                repeat_every_minutes: None,
            },
        ];
        let mapped = map_ladder_from_default(&asked, &methods, &current);
        assert_eq!(mapped.applied_steps.len(), 1);
        assert_eq!(mapped.applied_steps[0].channel, OnCallPageChannel::Sms);
        assert_eq!(mapped.left_out_channels, vec![OnCallPageChannel::Call]);
        // Custom channel kept AND email kept because Call was left out!
        assert_eq!(mapped.kept_steps.len(), 2);
        assert_eq!(mapped.steps.len(), 3);
    }

    #[test]
    fn plan_save_updates_wait_in_place_and_skips_archived_cells() {
        let cells = vec![
            LadderCell {
                rule_type: "When incident on-call policy is executed",
                severity_column: "incidentSeverityId",
                severity_id: "sev-live".to_string(),
                is_archived: false,
            },
            LadderCell {
                rule_type: "When incident on-call policy is executed",
                severity_column: "incidentSeverityId",
                severity_id: "sev-archived".to_string(),
                is_archived: true,
            },
        ];
        let rules = vec![
            RuleRow {
                id: "rule-1".to_string(),
                rule_type: "When incident on-call policy is executed".to_string(),
                incident_severity_id: Some("sev-live".to_string()),
                alert_severity_id: None,
                notify_after_minutes: 10,
                is_opt_out: false,
                push_notification_level: None,
                repeat_every_minutes: Some(0),
                method_column: Some("userSmsId"),
                method_id: Some("sms-1".to_string()),
            },
            RuleRow {
                id: "rule-archived".to_string(),
                rule_type: "When incident on-call policy is executed".to_string(),
                incident_severity_id: Some("sev-archived".to_string()),
                alert_severity_id: None,
                notify_after_minutes: 0,
                is_opt_out: false,
                push_notification_level: None,
                repeat_every_minutes: Some(0),
                method_column: Some("userEmailId"),
                method_id: Some("email-1".to_string()),
            },
        ];
        let target = vec![PagingLadderStep {
            method_column: "userSmsId",
            method_id: "sms-1".to_string(),
            notify_after_minutes: 0,
            push_notification_level: None,
            repeat_every_minutes: None,
        }];
        let plan = plan_save(&cells, &rules, &target);
        assert!(plan.create.is_empty());
        assert_eq!(plan.update.len(), 1);
        assert_eq!(plan.update[0].id, "rule-1");
        assert_eq!(plan.update[0].notify_after_minutes, Some(0));
        assert!(plan.delete.is_empty());
    }

    /// A plan looks at each step and each rule once, however many a person has.
    #[test]
    fn a_ladder_of_very_many_steps_is_planned_at_once() {
        const MANY: i64 = 20_000;
        let card = LadderCell {
            rule_type: "When incident on-call policy is executed",
            severity_column: "incidentSeverityId",
            severity_id: "critical".to_string(),
            is_archived: false,
        };
        let rules: Vec<RuleRow> = (0..MANY)
            .map(|hook| RuleRow {
                id: format!("rule-{hook}"),
                rule_type: card.rule_type.to_string(),
                incident_severity_id: Some(card.severity_id.clone()),
                alert_severity_id: None,
                notify_after_minutes: 1,
                is_opt_out: false,
                push_notification_level: None,
                repeat_every_minutes: Some(0),
                method_column: Some("userWebhookId"),
                method_id: Some(format!("hook-{hook}")),
            })
            .collect();
        // The first hook is not in the ladder any more, and one is new. Every other one is later.
        let steps: Vec<PagingLadderStep> = (1..=MANY)
            .map(|hook| PagingLadderStep {
                method_column: "userWebhookId",
                method_id: format!("hook-{hook}"),
                notify_after_minutes: 1 + hook % 2,
                push_notification_level: None,
                repeat_every_minutes: None,
            })
            .collect();
        let began = std::time::Instant::now();
        let plan = plan_save(&[card], &rules, &steps);
        let took = began.elapsed();
        assert!(took < std::time::Duration::from_secs(20), "{took:?}");
        assert_eq!(plan.unchanged_count as i64, MANY / 2 - 1);
        assert_eq!(plan.update.len() as i64, MANY / 2);
        assert_eq!(plan.delete, ["rule-0"]);
        assert_eq!(plan.create.len(), 1);
        assert_eq!(plan.create[0].method_id, format!("hook-{MANY}"));
    }
}

#[cfg(test)]
#[path = "ladder_tests.rs"]
mod ladder_tests;
