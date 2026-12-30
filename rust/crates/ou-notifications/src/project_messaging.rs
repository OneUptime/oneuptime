//! A project's paid messaging - SMS, phone calls, WhatsApp and Telegram - as the Node release's
//! senders held each message to it (`SmsService`, `CallService`, `WhatsAppService`,
//! `TelegramService` and `MessagingBalance`): nothing for a project a master admin blocked,
//! nothing on a channel the project turned off, nothing its balance cannot pay for where
//! OneUptime bills (its owners told once each time a channel is off or the balance is used up,
//! `owners_notice`), and a message that went out on the
//! server's account paid from the balance in one statement. Where the project turned Auto
//! Recharge on, a balance below the balance it recharges at is recharged first
//! (`NotificationService.rechargeIfBalanceIsLow`), by the [`AutoRechargeHandler`] the server
//! registered as it started ([`register_auto_recharge_handler`]).
//!
//! `ChannelDispatcher` (`ou-workers`) holds every message the server sends itself to
//! [`check_project_channel_gate_with_notice`] and pays with [`pay_for_message`], in the write
//! that says in the message's log what became of it.

use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use sqlx::{PgExecutor, PgPool, Row};
use uuid::Uuid;

pub use self::owners_notice::channels_switched;
use self::owners_notice::{HeldFor, OwnersNotice};
use crate::email_service::MailService;
use crate::sms_or_call_auto_recharge::AutoRechargeSettings;
use crate::telephony_config::{count_sms_segments, is_high_risk_phone_number};

mod owners_notice;

/// The page of the Dashboard that has the channels' switches, the balance that pays for them and
/// its Auto Recharge.
const CHANNELS_PAGE: &str = "Project Settings > Notifications > Notification Channels";

/// Per-channel messaging costs in integer US cents, as the server is configured with them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessagingCostConfig {
    /// `SMS_DEFAULT_COST_IN_CENTS` (per segment).
    pub sms_default_cents: i32,
    /// `SMS_HIGH_RISK_COST_IN_CENTS` (per segment).
    pub sms_high_risk_cents: i32,
    /// `CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE`.
    pub call_default_cents_per_min: i32,
    /// `CALL_HIGH_RISK_COST_IN_CENTS_PER_MINUTE`.
    pub call_high_risk_cents_per_min: i32,
    /// `WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS` (per message).
    pub whatsapp_default_cents: i32,
    /// `TELEGRAM_TEXT_DEFAULT_COST_IN_CENTS` (per message).
    pub telegram_default_cents: i32,
}

impl MessagingCostConfig {
    /// Reads whole-cent messaging costs with `setting` (each `0` when unset or not a number).
    pub fn from_settings(setting: impl Fn(&str) -> Option<String>) -> Self {
        let read_i32 = |key: &str| -> i32 {
            setting(key)
                .and_then(|v| v.trim().parse::<i32>().ok())
                .unwrap_or(0)
                .max(0)
        };
        Self {
            sms_default_cents: read_i32("SMS_DEFAULT_COST_IN_CENTS"),
            sms_high_risk_cents: read_i32("SMS_HIGH_RISK_COST_IN_CENTS"),
            call_default_cents_per_min: read_i32("CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE"),
            call_high_risk_cents_per_min: read_i32("CALL_HIGH_RISK_COST_IN_CENTS_PER_MINUTE"),
            whatsapp_default_cents: read_i32("WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS"),
            telegram_default_cents: read_i32("TELEGRAM_TEXT_DEFAULT_COST_IN_CENTS"),
        }
    }

    /// What an SMS of `text` to `to` costs: every segment it is sent in, at the high-risk price
    /// for a number of a high-risk country when one is set (`MessagingBalance.getCostInUSDCents`).
    pub fn sms_cost_cents(&self, to: &str, text: &str) -> i32 {
        let per_segment = if is_high_risk_phone_number(to) && self.sms_high_risk_cents > 0 {
            self.sms_high_risk_cents
        } else {
            self.sms_default_cents
        };
        i32::try_from(count_sms_segments(text))
            .unwrap_or(1)
            .saturating_mul(per_segment)
    }

    /// What a call to `to` costs as it is placed: a minute, at the high-risk price for a number
    /// of a high-risk country when one is set.
    pub fn call_cost_cents(&self, to: &str) -> i32 {
        if is_high_risk_phone_number(to) && self.call_high_risk_cents_per_min > 0 {
            self.call_high_risk_cents_per_min
        } else {
            self.call_default_cents_per_min
        }
    }
}

/// Paid channel subject to per-project enable switches and balance accounting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaidMessagingChannel {
    /// SMS messaging (`enableSmsNotifications`).
    Sms,
    /// Voice call (`enableCallNotifications`).
    Call,
    /// WhatsApp messaging (`enableWhatsAppNotifications`).
    WhatsApp,
    /// Telegram messaging (`enableTelegramNotifications`).
    Telegram,
}

impl PaidMessagingChannel {
    /// Every channel a project switches on and off.
    pub const ALL: [Self; 4] = [Self::Sms, Self::Call, Self::WhatsApp, Self::Telegram];

    /// The project's switch for this channel.
    pub fn project_flag_column(self) -> &'static str {
        match self {
            Self::Sms => "enableSmsNotifications",
            Self::Call => "enableCallNotifications",
            Self::WhatsApp => "enableWhatsAppNotifications",
            Self::Telegram => "enableTelegramNotifications",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Sms => "SMS",
            Self::Call => "Call",
            Self::WhatsApp => "WhatsApp",
            Self::Telegram => "Telegram",
        }
    }

    /// Why a message on this channel costing `cost_cents` was not sent on a balance of
    /// `balance_cents`, as its log and the page it is of say it: how much is left, then who can
    /// add to it and where (`getProjectBalanceMessageNotSentReason`). The Dashboard reads it back
    /// to say it in the reader's language (`readOnCallTestPageDeliveryLine`).
    pub fn low_balance_message(self, balance_cents: i32, cost_cents: i32) -> String {
        format!(
            "{} {}",
            self.balance_shortfall(balance_cents, cost_cents),
            CannotSend::BalanceTooLow.who_can_help("it")
        )
    }

    /// What is left of a project's balance beside what a message on this channel costs
    /// (`getProjectBalanceShortfallSentence`).
    fn balance_shortfall(self, balance_cents: i32, cost_cents: i32) -> String {
        if balance_cents <= 0 {
            return "This project's balance is used up.".to_owned();
        }
        let message = match self {
            Self::Sms => "this SMS",
            Self::Call => "this call",
            Self::WhatsApp => "this WhatsApp message",
            Self::Telegram => "this Telegram message",
        };
        // Held to its unit by a space that does not break.
        let usd = |cents: i32| format!("{:.2}\u{A0}USD", f64::from(cents) / 100.0);
        format!(
            "This project's balance ({}) is less than {message} costs ({}).",
            usd(balance_cents),
            usd(cost_cents)
        )
    }
}

/// A message about to go out for a project: what the project has to have for it, and what the
/// project's owners are told when it does not go out.
#[derive(Debug, Clone, Copy)]
pub struct MessageForProject<'a> {
    /// What it goes out through.
    pub channel: PaidMessagingChannel,
    /// What it costs, in US cents.
    pub cost_cents: i32,
    /// Whether the project's balance pays for it.
    pub should_charge: bool,
    /// The number, or the chat, it goes to.
    pub to: &'a str,
    /// What it says, as its log keeps it: without a code or a link that is a secret. `None` for
    /// a call, and where the owners are not to read it.
    pub said: Option<&'a str>,
}

impl MessageForProject<'_> {
    /// Why it is not sent on a balance of `balance_cents`.
    fn shortfall(&self, balance_cents: i32) -> String {
        self.channel
            .balance_shortfall(balance_cents, self.cost_cents)
    }
}

/// Why nothing can be sent to a project's members on a paid channel, as whoever asked is told -
/// a person who adds a number, or wants its code again. It names who can change that: they may
/// not be allowed to themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotSend {
    /// The project has the channel turned off (`getProjectNotificationChannelOffMessage`).
    ChannelOff,
    /// Its balance is too low to pay for a message (`getProjectBalanceTooLowMessage`).
    BalanceTooLow,
    /// Neither the project nor the server has an account to send from
    /// (`getNoTwilioAccountMessage`).
    NoAccount,
}

impl CannotSend {
    /// What is said of a message on `channel`.
    pub fn message(self, channel: PaidMessagingChannel) -> String {
        let (name, are, it, send) = match channel {
            PaidMessagingChannel::Sms => ("SMS", "is", "it", "send SMS"),
            PaidMessagingChannel::Call => ("Phone calls", "are", "them", "make phone calls"),
            PaidMessagingChannel::WhatsApp => ("WhatsApp", "is", "it", "send WhatsApp messages"),
            PaidMessagingChannel::Telegram => ("Telegram", "is", "it", "send Telegram messages"),
        };
        let why = match self {
            Self::ChannelOff => format!("{name} {are} off in this project."),
            Self::BalanceTooLow => format!("This project's balance is too low to {send}."),
            Self::NoAccount => format!("No Twilio account is set up to {send}."),
        };
        format!("{why} {}", self.who_can_help(it))
    }

    /// What is said of the code for a number for incoming calls, which goes out by SMS.
    pub fn message_for_incoming_call_number(self) -> String {
        let why = match self {
            Self::ChannelOff => "which is off in this project",
            Self::BalanceTooLow => "and this project's balance is too low to send SMS",
            Self::NoAccount => "and no Twilio account is set up to send SMS",
        };
        format!(
            "Numbers for incoming calls are verified by SMS, {why}. {}",
            self.who_can_help("it")
        )
    }

    fn who_can_help(self, it: &str) -> String {
        match self {
            Self::ChannelOff => format!("A Project Owner, a Billing Admin or someone with Manage Billing can turn {it} on in {CHANNELS_PAGE}."),
            Self::BalanceTooLow => format!("A Project Owner or someone with Manage Billing can add balance in {CHANNELS_PAGE}."),
            Self::NoAccount => format!("The OneUptime server's administrator can add one in Admin Dashboard > Settings > Call and SMS, or a Project Owner, a Project Admin or someone with Create Call and SMS can add this project's own in {CHANNELS_PAGE}."),
        }
    }
}

/// Result of checking a project's channel gate and messaging balance before send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelGateOutcome {
    /// Delivery may proceed.
    Allowed,
    /// Project is blocked (`Project.isBlocked = TRUE`).
    ProjectBlocked,
    /// Channel switch is disabled on the project.
    ChannelDisabled(String),
    /// Project messaging balance is `0` or below, or lower than `cost_cents`.
    LowBalance {
        /// Current balance in US cents.
        current_cents: i32,
        /// Required cost in US cents.
        required_cents: i32,
    },
}

/// Auto Recharge of a project's SMS and call balance (`NotificationService.rechargeIfBalanceIsLow`),
/// which every SMS, call, WhatsApp and Telegram message paid from the balance asks first.
#[async_trait]
pub trait AutoRechargeHandler: Send + Sync + fmt::Debug {
    /// Recharges the project's balance when Auto Recharge is set up and the balance is below the
    /// balance it recharges at - once, however many messages ask at once - and answers the
    /// balance afterwards, which the message is paid from. An error is a recharge that failed:
    /// the message goes on with the balance there is.
    async fn recharge_if_balance_is_low(&self, project_id: Uuid) -> Result<i32, String>;
}

/// The Auto Recharge every message's gate asks, once the server registered one.
static AUTO_RECHARGE: RwLock<Option<Arc<dyn AutoRechargeHandler>>> = RwLock::new(None);

/// Points every message's gate at `handler`, or at none: the server registers its Auto Recharge
/// as it starts, where it bills its projects and has a payment provider to charge. Until then,
/// and on a server that does not, a balance too low for a message is not recharged.
pub fn register_auto_recharge_handler(handler: Option<Arc<dyn AutoRechargeHandler>>) {
    *AUTO_RECHARGE
        .write()
        .unwrap_or_else(PoisonError::into_inner) = handler;
}

/// The Auto Recharge registered, when one is.
fn registered_auto_recharge_handler() -> Option<Arc<dyn AutoRechargeHandler>> {
    AUTO_RECHARGE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Whether `message` may go out for `project_id`: not for a project a master admin blocked, nor on
/// a channel the project turned off, nor - when the balance pays for it - on a balance of `0` or
/// below, or below what it costs. Where the project turned Auto Recharge on, a balance below the
/// balance it recharges at is recharged first, as Node's senders asked
/// `NotificationService.rechargeIfBalanceIsLow` (a recharge that fails is logged, and the message
/// goes on with the balance there is). The owners are told once a channel off or a balance used
/// up holds a message back, which one, and where to put it right (`owners_notice`).
pub async fn check_project_channel_gate_with_notice(
    pool: &PgPool,
    project_id: Uuid,
    message: &MessageForProject<'_>,
    mail_service: Option<&Arc<MailService>>,
    public_base_url: &str,
) -> Result<ChannelGateOutcome, sqlx::Error> {
    let MessageForProject {
        channel,
        cost_cents,
        should_charge,
        ..
    } = *message;
    let col = channel.project_flag_column();
    let sql = format!(
        r#"SELECT "name",
                  COALESCE("isBlocked", FALSE) AS "isBlocked",
                  COALESCE("{col}", FALSE) AS "enabled",
                  COALESCE("smsOrCallCurrentBalanceInUSDCents", 0) AS "balance",
                  COALESCE("enableAutoRechargeSmsOrCallBalance", FALSE) AS "autoRecharge",
                  COALESCE("autoRechargeSmsOrCallByBalanceInUSD", 0) AS "rechargeAmountUsd",
                  COALESCE("autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD", 0) AS "rechargeThresholdUsd"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(ChannelGateOutcome::ChannelDisabled(
            "Project not found.".to_string(),
        ));
    };

    let project_name: String = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_else(|| "your project".to_owned());
    let is_blocked: bool = row.try_get("isBlocked").unwrap_or(false);
    if is_blocked {
        return Ok(ChannelGateOutcome::ProjectBlocked);
    }

    let held_back = |held_for: HeldFor| OwnersNotice {
        project_id,
        project_name: &project_name,
        message,
        held_for,
        public_base_url,
    };
    let enabled: bool = row.try_get("enabled").unwrap_or(false);
    if !enabled {
        held_back(HeldFor::ChannelOff)
            .tell_once(pool, mail_service)
            .await?;
        return Ok(ChannelGateOutcome::ChannelDisabled(
            CannotSend::ChannelOff.message(channel),
        ));
    }

    if should_charge {
        let mut balance: i32 = row.try_get("balance").unwrap_or(0);
        let auto_recharge = AutoRechargeSettings {
            is_enabled: row.try_get("autoRecharge").unwrap_or(false),
            recharge_by_in_usd: row.try_get("rechargeAmountUsd").unwrap_or(0),
            when_balance_falls_to_in_usd: row.try_get("rechargeThresholdUsd").unwrap_or(0),
        };
        // The row just read is Auto Recharge's first look: most messages end here, with no
        // charge. One that finds the balance low asks the recharge, which looks again under its
        // lock.
        if auto_recharge.needs_recharge(balance) {
            if let Some(handler) = registered_auto_recharge_handler() {
                match handler.recharge_if_balance_is_low(project_id).await {
                    Ok(recharged) => balance = recharged,
                    Err(error) => tracing::error!(
                        %project_id,
                        %error,
                        "SMS and call balance: Auto Recharge did not add to the balance of project {project_id}; the message goes on with the balance there is."
                    ),
                }
            }
        }

        if balance <= 0 || balance < cost_cents {
            held_back(HeldFor::Balance(balance))
                .tell_once(pool, mail_service)
                .await?;
            return Ok(ChannelGateOutcome::LowBalance {
                current_cents: balance,
                required_cents: cost_cents,
            });
        }
    }

    Ok(ChannelGateOutcome::Allowed)
}

/// What a project is called, which a gateway is told with the project's messages.
pub async fn project_name(pool: &PgPool, project_id: Uuid) -> Result<Option<String>, sqlx::Error> {
    let name: Option<Option<String>> =
        sqlx::query_scalar(r#"SELECT "name" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_optional(pool)
            .await?;
    Ok(name.flatten())
}

/// Whether the calls that page somebody in a project find out if voicemail answered them. It is
/// on until the project switches it off, as the provider charges for each call it checks.
pub async fn detects_voicemail(pool: &PgPool, project_id: Uuid) -> Result<bool, sqlx::Error> {
    let is_on: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "detectVoicemailOnCalls" FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok(is_on.flatten().unwrap_or(true))
}

/// Takes what a message cost off the balance of its project, once its provider took it. Answers
/// the balance that this leaves, or `None` when there was nothing to pay.
pub async fn pay_for_message(
    database: impl PgExecutor<'_>,
    project_id: Uuid,
    cost_cents: i32,
) -> Result<Option<i32>, sqlx::Error> {
    if cost_cents <= 0 {
        return Ok(None);
    }
    sqlx::query_scalar(
        r#"UPDATE "Project"
           SET "smsOrCallCurrentBalanceInUSDCents" = "smsOrCallCurrentBalanceInUSDCents" - $2,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           RETURNING "smsOrCallCurrentBalanceInUSDCents""#,
    )
    .bind(project_id)
    .bind(cost_cents)
    .fetch_optional(database)
    .await
}

/// [`pay_for_message`], which never fails the message: a balance that could not be written is
/// logged.
pub async fn deduct_project_messaging_balance(
    pool: &PgPool,
    project_id: Uuid,
    cost_cents: i32,
) -> Option<i32> {
    match pay_for_message(pool, project_id, cost_cents).await {
        Ok(balance) => balance,
        Err(err) => {
            tracing::warn!(
                project_id = %project_id,
                cost_cents,
                "Failed to deduct messaging balance after delivery: {err}"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Map, Value};

    use super::*;

    /// A message on `channel` that costs 5 cents of the project's balance.
    fn message(channel: PaidMessagingChannel) -> MessageForProject<'static> {
        MessageForProject {
            channel,
            cost_cents: 5,
            should_charge: true,
            to: "+14155550100",
            said: None,
        }
    }

    /// `tests/fixtures/held_message_reasons.json` has the sentences as they are written here, and
    /// the Dashboard's own readers read them there (`RustHeldMessageReasons.test.ts`).
    #[test]
    fn a_message_held_back_says_why_in_words_the_dashboard_reads() -> Result<(), serde_json::Error>
    {
        let mut reasons = Map::new();
        for channel in [
            PaidMessagingChannel::Sms,
            PaidMessagingChannel::Call,
            PaidMessagingChannel::WhatsApp,
            PaidMessagingChannel::Telegram,
        ] {
            reasons.insert(
                channel.label().to_owned(),
                json!({
                    "off": CannotSend::ChannelOff.message(channel),
                    "usedUp": channel.low_balance_message(0, 10),
                    "tooLow": channel.low_balance_message(5, 10),
                }),
            );
        }
        let read: Value =
            serde_json::from_str(include_str!("../tests/fixtures/held_message_reasons.json"))?;
        assert_eq!(Value::Object(reasons), read);
        // A balance below nothing is used up too.
        assert_eq!(
            PaidMessagingChannel::Sms.low_balance_message(-5, 0),
            PaidMessagingChannel::Sms.low_balance_message(0, 10)
        );
        Ok(())
    }

    #[test]
    fn costs_are_read_in_whole_cents_and_never_below_nothing() {
        let costs = MessagingCostConfig::from_settings(|key| match key {
            "SMS_DEFAULT_COST_IN_CENTS" => Some(" 5 ".to_string()),
            "SMS_HIGH_RISK_COST_IN_CENTS" => Some("12".to_string()),
            "CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE" => Some("7".to_string()),
            "CALL_HIGH_RISK_COST_IN_CENTS_PER_MINUTE" => Some("-3".to_string()),
            "WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS" => Some("two".to_string()),
            _ => None,
        });
        assert_eq!(
            costs,
            MessagingCostConfig {
                sms_default_cents: 5,
                sms_high_risk_cents: 12,
                call_default_cents_per_min: 7,
                call_high_risk_cents_per_min: 0,
                whatsapp_default_cents: 0,
                telegram_default_cents: 0,
            }
        );
    }

    #[test]
    fn an_sms_costs_each_segment_and_a_high_risk_number_its_own_price() {
        let costs = MessagingCostConfig {
            sms_default_cents: 5,
            sms_high_risk_cents: 12,
            call_default_cents_per_min: 7,
            call_high_risk_cents_per_min: 0,
            ..MessagingCostConfig::default()
        };
        assert_eq!(
            costs.sms_cost_cents("+15557654321", "Checkout API is down"),
            5
        );
        assert_eq!(costs.sms_cost_cents("+15557654321", &"a".repeat(161)), 10);
        // Cuba is a high-risk country: its own price a segment.
        assert_eq!(
            costs.sms_cost_cents("+5352345678", "Checkout API is down"),
            12
        );
        assert_eq!(costs.call_cost_cents("+15557654321"), 7);
        // No high-risk call price set: the default one.
        assert_eq!(costs.call_cost_cents("+5352345678"), 7);
    }

    #[test]
    fn high_risk_call_cost_uses_configured_rate() {
        let high_call_costs = MessagingCostConfig {
            call_default_cents_per_min: 7,
            call_high_risk_cents_per_min: 25,
            ..MessagingCostConfig::default()
        };
        assert_eq!(high_call_costs.call_cost_cents("+5352345678"), 25);
    }

    #[tokio::test]
    async fn channel_gate_handles_missing_blocked_and_closed_pool_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };

        // 1. Missing project -> ChannelDisabled
        let missing_pid = Uuid::new_v4();
        assert!(matches!(
            check_project_channel_gate_with_notice(
                &pool,
                missing_pid,
                &message(PaidMessagingChannel::Sms),
                None,
                "https://app.test",
            )
            .await?,
            ChannelGateOutcome::ChannelDisabled(_)
        ));

        // 2. Blocked project -> ProjectBlocked
        let blocked_pid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "isBlocked", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Blk Proj', $2, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(blocked_pid)
        .bind(format!("bp-{}", blocked_pid.simple()))
        .execute(&pool)
        .await?;
        assert!(matches!(
            check_project_channel_gate_with_notice(
                &pool,
                blocked_pid,
                &message(PaidMessagingChannel::Call),
                None,
                "https://app.test",
            )
            .await?,
            ChannelGateOutcome::ProjectBlocked
        ));

        // 3. Closed pool -> deduct error returns None
        pool.close().await;
        assert!(deduct_project_messaging_balance(&pool, blocked_pid, 5)
            .await
            .is_none());

        Ok(())
    }
}
