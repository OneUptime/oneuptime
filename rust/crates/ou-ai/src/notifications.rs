//! Project-owner emails and operator Slack alerts for AI credits and daily AI limits
//! (`#13950`, `#14195`, `#14281`), matching Node's:
//! - `AIBillingService` recharge confirmation email + failed auto-recharge email (once in 24h,
//!   `BillingFailureNoticeThrottle`);
//! - `OperatorSlackNotice.getBalanceRefilledText` posted to
//!   `NotificationSlackWebhookOnSubscriptionUpdate`;
//! - `AiCreditsUsedUpOwnerNotice` (`lowAiBalanceNotificationSentToOwners` atomic claim);
//! - `ProjectAiDailyLimitOwnerNotice` (`aiDailyTokenLimitReachedAt` /
//!   `aiDailySpendLimitReachedAt` atomic daily claim).
//!
//! That credits are used up, a daily limit is reached or a recharge failed is written down as owed
//! with what notes it; a job tells the owners ([`crate::owner_notices`]).

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Datelike, Timelike, Utc};
use http::{HeaderMap, HeaderValue, Method};
pub use ou_billing::cloud_marketplace_display_name;
use ou_http_kit::{send_pinned_request, RetryConfig, SsrfPolicy};
use ou_markdown::SafeHtml;
use ou_notifications::{installation_brand, InstallationBrand};
use parking_lot::Mutex;
use serde_json::json;
use url::Url;
use uuid::Uuid;

use crate::daily_limits::{
    day_start, reached_sentence, who_can_change_sentence, ProjectAiDailyLimit,
    PROJECT_AI_DAILY_LIMITS_LOCATION,
};
use crate::owner_notices::AiDailyLimitNotice;
use crate::store::{ProjectAiStore, ProjectBillingDetails, ProjectOwnerRecipient};
use crate::usage::ProjectAiDailyLimitStatus;

/// `GlobalCache` namespace for 24h billing failure notice throttling
/// (`BILLING_FAILURE_NOTICE_NAMESPACE`).
pub const BILLING_FAILURE_NOTICE_NAMESPACE: &str = "billing-failure-notice";

/// `BillingFailureNoticeKind.AiCreditRechargeFailed`.
pub const AI_CREDIT_RECHARGE_FAILED_KIND: &str = "ai-credit-recharge-failed";

/// 24-hour throttle window for auto-recharge failure owner notices.
pub const BILLING_FAILURE_NOTICE_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);

/// Settings route path for AI credits (`PROJECT_BALANCE_SETTINGS_PATH[ProjectBalanceType.AI]`).
pub const PROJECT_AI_CREDITS_SETTINGS_PATH: &str = "settings/ai-credits";

/// Settings route path for daily AI limits (`PROJECT_AI_DAILY_LIMITS_SETTINGS_PATH`).
pub const PROJECT_AI_DAILY_LIMITS_SETTINGS_PATH: &str = "settings/ai-features";

/// First paragraph of the AI credits used-up owner notice
/// (`PROJECT_AI_CREDITS_USED_UP_OWNER_SENTENCE`).
pub const PROJECT_AI_CREDITS_USED_UP_OWNER_SENTENCE: &str = "This project's AI credits are used up, so OneUptime AI has stopped: Ask AI, investigations and the other AI features paid from them are refused until credits are added.";

/// Action sentence when Auto Recharge is on and could not add credits
/// (`PROJECT_AI_AUTO_RECHARGE_COULD_NOT_ADD_OWNER_SENTENCE`).
pub const PROJECT_AI_AUTO_RECHARGE_COULD_NOT_ADD_OWNER_SENTENCE: &str = "Auto Recharge is on, but it could not add AI credits. Check the payment method in Project Settings > Billing and Invoices > Billing, or add AI credits in Project Settings → AI → AI Credits.";

/// Action sentence when Auto Recharge is off (`getProjectBalanceOwnerSentence(AI)`).
pub const PROJECT_AI_BALANCE_OWNER_SENTENCE: &str = "Add AI credits in Project Settings → AI → AI Credits, or turn on Auto Recharge there so they do not run out.";

/// Final paragraph of the AI credits used-up owner notice
/// (`PROJECT_AI_CREDITS_USED_UP_OWNER_FREQUENCY_SENTENCE`).
pub const PROJECT_AI_CREDITS_USED_UP_OWNER_FREQUENCY_SENTENCE: &str =
    "Project Owners get this email once each time the AI credits run out.";

/// Final paragraph of the daily AI limit owner notice.
pub const PROJECT_AI_DAILY_LIMIT_OWNER_FREQUENCY_SENTENCE: &str =
    "Project Owners get this email once a day for each limit, the first time it is reached.";

/// Maximum cached `(project_id, limit) -> day_start` entries in [`DailyLimitNoticeTracker`].
const MAX_REMEMBERED_DAYS: usize = 10_000;

/// One email sent to a project's owners (`ProjectService.sendEmailToProjectOwners`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerEmailMessage {
    /// Target project.
    pub project_id: Uuid,
    /// Accepted project-owner recipients.
    pub recipients: Vec<ProjectOwnerRecipient>,
    /// Email subject.
    pub subject: String,
    /// What it says.
    pub message: SafeHtml,
}

/// One message posted to an operator Slack incoming webhook (`OperatorSlackNotice.post`).
#[derive(Clone, PartialEq, Eq)]
pub struct OperatorSlackMessage {
    /// Incoming Slack webhook URL (`NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE`).
    pub webhook_url: String,
    /// Slack mrkdwn body text.
    pub text: String,
    /// Log context label (e.g. `"AI balance refill"`).
    pub about: String,
    /// Related project, if known.
    pub project_id: Option<Uuid>,
}

impl fmt::Debug for OperatorSlackMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OperatorSlackMessage")
            .field("webhook_url", &"[REDACTED]")
            .field("text", &self.text)
            .field("about", &self.about)
            .field("project_id", &self.project_id)
            .finish()
    }
}

/// Pluggable delivery backend for project-owner emails and operator Slack webhooks.
#[async_trait]
pub trait AiNotificationSender: Send + Sync + fmt::Debug {
    /// Delivers `email` to the project's owners (`ProjectService.sendEmailToProjectOwners`).
    async fn send_owner_email(&self, email: OwnerEmailMessage) -> Result<(), String>;

    /// Posts `notice` to the operator's Slack channel (`OperatorSlackNotice.post`).
    async fn post_operator_slack(&self, notice: OperatorSlackMessage) -> Result<(), String>;
}

/// Default no-op notifier when no mailer or Slack transport is wired into `AiBilling` / `AiService`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopAiNotificationSender;

#[async_trait]
impl AiNotificationSender for NoopAiNotificationSender {
    async fn send_owner_email(&self, email: OwnerEmailMessage) -> Result<(), String> {
        tracing::debug!(
            project_id = %email.project_id,
            recipient_count = email.recipients.len(),
            subject = %email.subject,
            "AI owner email dropped: no AiNotificationSender configured"
        );
        Ok(())
    }

    async fn post_operator_slack(&self, notice: OperatorSlackMessage) -> Result<(), String> {
        tracing::debug!(
            project_id = ?notice.project_id,
            about = %notice.about,
            "AI operator Slack notice dropped: no AiNotificationSender configured"
        );
        Ok(())
    }
}

/// Posts operator Slack incoming webhooks over HTTPS with DNS-pinned SSRF protection
/// (`OperatorSlackNotice.post`). Owner emails are forwarded to an optional inner sender.
#[derive(Debug, Clone)]
pub struct HttpOperatorSlackSender {
    inner_owner_mailer: Option<Arc<dyn AiNotificationSender>>,
    ssrf_policy: SsrfPolicy,
}

impl Default for HttpOperatorSlackSender {
    fn default() -> Self {
        Self::new(None)
    }
}

impl HttpOperatorSlackSender {
    /// Creates an operator Slack webhook sender with an optional inner owner-email sender.
    pub fn new(inner_owner_mailer: Option<Arc<dyn AiNotificationSender>>) -> Self {
        Self {
            inner_owner_mailer,
            ssrf_policy: SsrfPolicy {
                allowed_protocols: vec!["https".to_string()],
                ..SsrfPolicy::default()
            },
        }
    }

    /// Overrides the SSRF policy (for loopback mock webhook tests).
    pub fn with_ssrf_policy(mut self, ssrf_policy: SsrfPolicy) -> Self {
        self.ssrf_policy = ssrf_policy;
        self
    }
}

#[async_trait]
impl AiNotificationSender for HttpOperatorSlackSender {
    async fn send_owner_email(&self, email: OwnerEmailMessage) -> Result<(), String> {
        if let Some(inner) = &self.inner_owner_mailer {
            inner.send_owner_email(email).await
        } else {
            NoopAiNotificationSender.send_owner_email(email).await
        }
    }

    async fn post_operator_slack(&self, notice: OperatorSlackMessage) -> Result<(), String> {
        let parsed = Url::parse(notice.webhook_url.trim())
            .map_err(|err| format!("invalid Slack webhook URL: {err}"))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| "Slack webhook URL missing host".to_string())?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let port = parsed.port_or_known_default().unwrap_or(443);
        let ips: Vec<std::net::IpAddr> = if let Ok(ip) = host.parse() {
            vec![ip]
        } else {
            tokio::net::lookup_host((host.as_str(), port))
                .await
                .map_err(|err| format!("DNS resolution failed for Slack webhook: {err}"))?
                .map(|sa| sa.ip())
                .collect()
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        let payload = json!({ "text": notice.text }).to_string();
        let retry = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::ZERO,
            max_delay: Duration::ZERO,
            request_timeout: Duration::from_secs(10),
            max_response_bytes: ou_http_kit::WEBHOOK_MAX_RESPONSE_BYTES,
        };
        let response = send_pinned_request(
            &self.ssrf_policy,
            &retry,
            Method::POST,
            notice.webhook_url.trim(),
            ips,
            headers,
            Some(Bytes::from(payload)),
        )
        .await
        .map_err(|err| format!("Error sending slack message for {}: {err}", notice.about))?;
        if !response.status.is_success() {
            return Err(format!(
                "Error sending slack message for {}: HTTP {}",
                notice.about,
                response.status.as_u16()
            ));
        }
        Ok(())
    }
}

/// In-memory recording notifier for unit and integration tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct RecordingAiNotificationSender {
    emails: Mutex<Vec<OwnerEmailMessage>>,
    slack_messages: Mutex<Vec<OperatorSlackMessage>>,
    fail_owner_emails: Mutex<Option<String>>,
    fail_slack: Mutex<Option<String>>,
}

#[cfg(any(test, feature = "testkit"))]
impl RecordingAiNotificationSender {
    /// Creates an empty recording notifier.
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures subsequent owner email deliveries to fail with `reason` (or `None` to succeed).
    pub fn set_fail_owner_emails(&self, reason: Option<String>) {
        *self.fail_owner_emails.lock() = reason;
    }

    /// Configures subsequent Slack posts to fail with `reason` (or `None` to succeed).
    pub fn set_fail_slack(&self, reason: Option<String>) {
        *self.fail_slack.lock() = reason;
    }

    /// Returns every recorded owner email in order.
    pub fn emails(&self) -> Vec<OwnerEmailMessage> {
        self.emails.lock().clone()
    }

    /// Returns every recorded operator Slack message in order.
    pub fn slack_messages(&self) -> Vec<OperatorSlackMessage> {
        self.slack_messages.lock().clone()
    }

    /// Clears all recorded emails and Slack messages.
    pub fn clear(&self) {
        self.emails.lock().clear();
        self.slack_messages.lock().clear();
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl AiNotificationSender for RecordingAiNotificationSender {
    async fn send_owner_email(&self, email: OwnerEmailMessage) -> Result<(), String> {
        if let Some(err) = self.fail_owner_emails.lock().clone() {
            return Err(err);
        }
        self.emails.lock().push(email);
        Ok(())
    }

    async fn post_operator_slack(&self, notice: OperatorSlackMessage) -> Result<(), String> {
        if let Some(err) = self.fail_slack.lock().clone() {
            return Err(err);
        }
        self.slack_messages.lock().push(notice);
        Ok(())
    }
}

/// Escapes Slack mrkdwn special characters in untrusted text so project names like `<!channel>`
/// cannot trigger channel mentions (`OperatorSlackNotice` + `FeedMarkdown.mdText`).
fn escape_slack_mrkdwn_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '*' | '_' | '~' | '`' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

/// Formats a finite USD figure as JavaScript's template interpolation writes it (`20`, `20.5`).
fn format_js_usd_number(amount: f64) -> String {
    if !amount.is_finite() {
        return "0".to_string();
    }
    if amount.fract() == 0.0 && amount >= i64::MIN as f64 && amount <= i64::MAX as f64 {
        (amount as i64).to_string()
    } else {
        // Trim trailing fractional zeros cleanly as JS does (`20.50` -> `20.5`).
        let s = format!("{amount:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Key used by Node's `BillingFailureNoticeThrottle` in `GlobalCache`:
/// `billing-failure-notice-<projectId>-ai-credit-recharge-failed`.
pub fn billing_failure_notice_throttle_key(project_id: Uuid) -> String {
    format!("{BILLING_FAILURE_NOTICE_NAMESPACE}-{project_id}-{AI_CREDIT_RECHARGE_FAILED_KIND}")
}

/// Owner email after a manual AI balance recharge (`AIBillingService.chargeAndCredit`).
#[derive(Debug, Clone, Copy)]
pub struct AiBalanceRechargeOwnerNotice;

impl AiBalanceRechargeOwnerNotice {
    /// `"AI Balance Recharge Successful for project - <name>"`
    pub fn subject(project_name: Option<&str>) -> String {
        format!(
            "AI Balance Recharge Successful for project - {}",
            project_name.unwrap_or("")
        )
    }

    /// Exact Node confirmation sentence with non-breaking space before `USD` and optional
    /// cloud marketplace billing sentence.
    pub fn message(
        project_name: Option<&str>,
        amount_in_usd: f64,
        updated_balance_in_usd_cents: i64,
        billing_marketplace: Option<&str>,
    ) -> SafeHtml {
        let name = project_name.unwrap_or("");
        let amount = format_js_usd_number(amount_in_usd);
        let balance = format_js_usd_number(updated_balance_in_usd_cents as f64 / 100.0);
        let marketplace_suffix = billing_marketplace
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|m| {
                format!(
                    " It is billed through {}.",
                    cloud_marketplace_display_name(m)
                )
            })
            .unwrap_or_default();
        SafeHtml::new().text(&format!(
            "We have successfully recharged your AI balance for project - {name} by {amount}\u{00A0}USD. Your current balance is {balance}\u{00A0}USD.{marketplace_suffix}"
        ))
    }
}

/// Owner email when automatic AI balance recharge fails (`AIBillingService.tellOwnersAutoRechargeFailed`).
#[derive(Debug, Clone, Copy)]
pub struct AiAutoRechargeFailedOwnerNotice;

impl AiAutoRechargeFailedOwnerNotice {
    /// `"ACTION REQUIRED: AI Balance Recharge Failed for project - <name>"`
    pub fn subject(project_name: Option<&str>) -> String {
        format!(
            "ACTION REQUIRED: AI Balance Recharge Failed for project - {}",
            project_name.unwrap_or("")
        )
    }

    /// Body when a cloud marketplace balance recharge fails automatically.
    pub fn marketplace_failure_body(
        project_name: Option<&str>,
        bad_data_message: Option<&str>,
    ) -> String {
        let name = project_name.unwrap_or("");
        let detail = bad_data_message
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or("Please try again later.");
        format!(
            "We have tried to recharge your AI balance for project - {name} and failed. {detail}"
        )
    }

    /// Body when Auto Recharge finds no payment method on file.
    pub fn no_payment_methods_body(project_name: Option<&str>) -> String {
        let name = project_name.unwrap_or("");
        format!(
            "We have tried to recharge your AI balance for project - {name} and failed. We could not find a payment method for the project. Please add a payment method in Project Settings."
        )
    }

    /// Body when charging the project's card fails automatically.
    pub fn charge_failed_body(project_name: Option<&str>) -> String {
        let name = project_name.unwrap_or("");
        format!(
            "We have tried to recharge your AI balance for project - {name} and failed. Please make sure your payment method is up to date and has sufficient balance. You can add new payment methods in Project Settings."
        )
    }
}

/// Operator Slack alert formatting (`Common/Server/Utils/OperatorSlackNotice.ts`).
#[derive(Debug, Clone, Copy)]
pub struct OperatorSlackNotice;

impl OperatorSlackNotice {
    /// `"$25\u{00A0}USD"` for whole dollars, `"$12.50\u{00A0}USD"` otherwise, `"N/A"` if non-finite.
    pub fn format_usd(amount_in_usd: f64) -> String {
        if !amount_in_usd.is_finite() {
            return "N/A".to_string();
        }
        let sign = if amount_in_usd < 0.0 { "-" } else { "" };
        let abs = amount_in_usd.abs();
        let digits = if abs.fract() == 0.0 && abs <= i64::MAX as f64 {
            (abs as i64).to_string()
        } else {
            format!("{abs:.2}")
        };
        format!("{sign}${digits}\u{00A0}USD")
    }

    /// Formats `OperatorSlackNotice.getBalanceRefilledText` for `ProjectBalanceType.AI`.
    pub fn ai_balance_refilled_text(
        project_id: Uuid,
        project: &ProjectBillingDetails,
        amount_in_usd: f64,
        current_balance_in_usd: f64,
        is_automatic: bool,
    ) -> String {
        let project_name = project
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or("N/A");
        let recharge_type = if is_automatic {
            "Auto Recharge"
        } else {
            "Manual"
        };
        let mut lines = vec![
            "*AI Balance Refilled:*".to_string(),
            format!("*Project Name:* {}", escape_slack_mrkdwn_text(project_name)),
            format!("*Project ID:* {project_id}"),
            format!("*Refill Amount:* {}", Self::format_usd(amount_in_usd)),
            format!(
                "*Current Balance:* {}",
                Self::format_usd(current_balance_in_usd)
            ),
            format!("*Recharge Type:* {recharge_type}"),
        ];
        if let Some(created_by) = describe_person(
            project.created_owner_name.as_deref(),
            project.created_owner_email.as_deref(),
        ) {
            lines.push(format!(
                "*Project Created By:* {}",
                escape_slack_mrkdwn_text(&created_by)
            ));
        }
        lines.join("\n")
    }
}

fn describe_person(name: Option<&str>, email: Option<&str>) -> Option<String> {
    let name = name.map(str::trim).unwrap_or("");
    let email = email.map(str::trim).unwrap_or("");
    match (!name.is_empty(), !email.is_empty()) {
        (true, true) => Some(format!("{name} ({email})")),
        (true, false) => Some(name.to_string()),
        (false, true) => Some(email.to_string()),
        (false, false) => None,
    }
}

/// Builds a dashboard route URL (`<dashboard_url>/<project_id>/<path>`), returning `None` if
/// `dashboard_url` is missing or lacks a hostname.
fn build_dashboard_settings_link(
    dashboard_url: Option<&str>,
    project_id: Uuid,
    settings_path: &str,
) -> Option<String> {
    let raw = dashboard_url?.trim();
    if raw.is_empty() {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    let base = raw.trim_end_matches('/');
    let path = settings_path.trim_start_matches('/');
    Some(format!("{base}/{project_id}/{path}"))
}

/// Outcome of [`AiCreditsUsedUpOwnerNotice`] (`AiCreditsUsedUpNoticeOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiCreditsUsedUpNoticeOutcome {
    /// The credits are not used up: nothing to tell.
    NotUsedUp,
    /// This caller won the claim: the project's owners are owed the email.
    Owed,
    /// They were told since credits were last added, or are owed it already.
    AlreadyTold,
    /// It could not be written down (logged): the next one that finds the credits used up does.
    Failed,
}

/// Once-per-refill owner email when AI credits run out (`AiCreditsUsedUpOwnerNotice.ts`).
#[derive(Debug, Clone, Copy)]
pub struct AiCreditsUsedUpOwnerNotice;

impl AiCreditsUsedUpOwnerNotice {
    /// `"AI credits used up for <project_name_or_'your project'>"`
    pub fn subject(project_name: Option<&str>) -> String {
        let name = project_name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or("your project");
        format!("AI credits used up for {name}")
    }

    /// Link to the project's AI Credits page, or `None` when `dashboard_url` is unset.
    pub fn settings_link(dashboard_url: Option<&str>, project_id: Uuid) -> Option<String> {
        build_dashboard_settings_link(dashboard_url, project_id, PROJECT_AI_CREDITS_SETTINGS_PATH)
    }

    /// Exact Node HTML body (`AiCreditsUsedUpOwnerNotice.getHtml` +
    /// `ProjectBalanceOwnerNotice.getHtml`).
    pub fn html(
        dashboard_url: Option<&str>,
        project_id: Uuid,
        is_auto_recharge_on: bool,
    ) -> SafeHtml {
        Self::html_for_brand(
            dashboard_url,
            project_id,
            is_auto_recharge_on,
            &installation_brand(),
        )
    }

    fn html_for_brand(
        dashboard_url: Option<&str>,
        project_id: Uuid,
        is_auto_recharge_on: bool,
        brand: &InstallationBrand,
    ) -> SafeHtml {
        let action_sentence = if is_auto_recharge_on {
            PROJECT_AI_AUTO_RECHARGE_COULD_NOT_ADD_OWNER_SENTENCE
        } else {
            PROJECT_AI_BALANCE_OWNER_SENTENCE
        };
        let action_block = match Self::settings_link(dashboard_url, project_id) {
            Some(link) => SafeHtml::new()
                .text(action_sentence)
                .lit(" <br/> <br/> ")
                .link(&link, &link),
            None => SafeHtml::new().text(action_sentence),
        };
        let stopped = brand.text(PROJECT_AI_CREDITS_USED_UP_OWNER_SENTENCE);
        SafeHtml::join(
            &[
                SafeHtml::new().text(&stopped),
                action_block,
                SafeHtml::new().text(PROJECT_AI_CREDITS_USED_UP_OWNER_FREQUENCY_SENTENCE),
            ],
            " <br/> <br/> ",
        )
    }

    /// Writes down once per refill that the project's owners are owed the email
    /// (`lowAiBalanceNotificationSentToOwners` with it). Never fails the caller.
    pub async fn notify_if_first(
        projects: &dyn ProjectAiStore,
        project_id: Uuid,
        already_told: bool,
    ) -> AiCreditsUsedUpNoticeOutcome {
        if already_told {
            return AiCreditsUsedUpNoticeOutcome::AlreadyTold;
        }
        match projects.claim_ai_credits_used_up_notice(project_id).await {
            Ok(true) => AiCreditsUsedUpNoticeOutcome::Owed,
            Ok(false) => AiCreditsUsedUpNoticeOutcome::AlreadyTold,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %error,
                    "AI credits: could not claim credits-used-up owner notice."
                );
                AiCreditsUsedUpNoticeOutcome::Failed
            }
        }
    }

    /// Reads the current project row (used after a billed call) and calls [`Self::notify_if_first`]
    /// only if the balance is now `<= 0` (`AiCreditsUsedUpOwnerNotice.notifyIfUsedUp`).
    pub async fn notify_if_used_up(
        projects: &dyn ProjectAiStore,
        project_id: Uuid,
    ) -> AiCreditsUsedUpNoticeOutcome {
        let row = match projects.project_ai_row(project_id).await {
            Ok(Some(row)) => row,
            Ok(None) => return AiCreditsUsedUpNoticeOutcome::NotUsedUp,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %error,
                    "AI credits: could not check whether AI credits are used up."
                );
                return AiCreditsUsedUpNoticeOutcome::Failed;
            }
        };
        if row.ai_current_balance_in_usd_cents > 0 {
            return AiCreditsUsedUpNoticeOutcome::NotUsedUp;
        }
        let already_told = row.low_ai_balance_notification_sent_to_owners;
        Self::notify_if_first(projects, project_id, already_told).await
    }
}

/// Outcome of [`DailyLimitNoticeTracker::notify_if_first_today`]
/// (`ProjectAiDailyLimitNoticeOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectAiDailyLimitNoticeOutcome {
    /// Neither daily limit was reached.
    NotReached,
    /// This caller won today's atomic claim: the project's owners are owed the email.
    Owed,
    /// They were told of this limit today, or are owed it already.
    AlreadyTold,
    /// It could not be written down (logged): the next one that the limit stops does.
    Failed,
}

/// Formats a UTC timestamp as `"HH:mm UTC on MMM D, YYYY"` (matching Node's moment format
/// `"HH:mm [UTC on] MMM D, YYYY"`).
pub fn format_reset_timestamp_utc(at: DateTime<Utc>) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = MONTHS
        .get(usize::try_from(at.month().saturating_sub(1)).unwrap_or(0))
        .copied()
        .unwrap_or("Jan");
    format!(
        "{:02}:{:02} UTC on {} {}, {}",
        at.hour(),
        at.minute(),
        month,
        at.day(),
        at.year()
    )
}

/// Once-per-UTC-day-per-limit owner email (`ProjectAiDailyLimitOwnerNotice.ts`).
#[derive(Debug, Clone, Copy)]
pub struct ProjectAiDailyLimitOwnerNotice;

impl ProjectAiDailyLimitOwnerNotice {
    /// `"Daily AI token limit reached for <name>"` or `"Daily AI spend limit reached for <name>"`.
    pub fn subject(limit: ProjectAiDailyLimit, project_name: Option<&str>) -> String {
        let kind = match limit {
            ProjectAiDailyLimit::Spend => "spend",
            ProjectAiDailyLimit::Tokens => "token",
        };
        let name = project_name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or("your project");
        format!("Daily AI {kind} limit reached for {name}")
    }

    /// Link to the project's AI Features settings page, or `None` when `dashboard_url` is unset.
    pub fn settings_link(dashboard_url: Option<&str>, project_id: Uuid) -> Option<String> {
        build_dashboard_settings_link(
            dashboard_url,
            project_id,
            PROJECT_AI_DAILY_LIMITS_SETTINGS_PATH,
        )
    }

    /// Exact Node HTML body (`ProjectAiDailyLimitOwnerNotice.getHtml`).
    pub fn html(
        dashboard_url: Option<&str>,
        project_id: Uuid,
        status: &ProjectAiDailyLimitStatus,
        may_change_limits: bool,
    ) -> SafeHtml {
        Self::html_for_brand(
            dashboard_url,
            project_id,
            status,
            may_change_limits,
            &installation_brand(),
        )
    }

    fn html_for_brand(
        dashboard_url: Option<&str>,
        project_id: Uuid,
        status: &ProjectAiDailyLimitStatus,
        may_change_limits: bool,
        brand: &InstallationBrand,
    ) -> SafeHtml {
        let resets_at = format_reset_timestamp_utc(status.resets_at);
        let paused = if status.reached_limit == Some(ProjectAiDailyLimit::Spend) {
            format!("AI billed to the project's AI credits is paused until {resets_at}, when the day's count starts again.")
        } else {
            format!(
                "{} AI is paused until {resets_at}, when the day's count starts again.",
                brand.name()
            )
        };
        let reached = reached_sentence(status.reached_limit, &status.limits, &status.usage);
        let mut paragraphs = vec![
            SafeHtml::new().text(&format!("{reached} {paused}")),
            SafeHtml::new().text("Incidents and alerts that are not investigated while it is paused are investigated after the reset, if they are still open."),
        ];

        let settings_link = if may_change_limits {
            Self::settings_link(dashboard_url, project_id)
        } else {
            None
        };

        if !may_change_limits {
            paragraphs.push(SafeHtml::new().text(&who_can_change_sentence()));
        } else if let Some(link) = settings_link {
            paragraphs.push(
                SafeHtml::new()
                    .text(&format!(
                        "To raise or remove the limit, go to {PROJECT_AI_DAILY_LIMITS_LOCATION}:"
                    ))
                    .lit(" <br/> ")
                    .link(&link, &link),
            );
        } else {
            paragraphs.push(SafeHtml::new().text(&format!(
                "To raise or remove the limit, go to {PROJECT_AI_DAILY_LIMITS_LOCATION}."
            )));
        }

        paragraphs.push(SafeHtml::new().text(PROJECT_AI_DAILY_LIMIT_OWNER_FREQUENCY_SENTENCE));
        SafeHtml::join(&paragraphs, " <br/> <br/> ")
    }
}

/// Process-local bounded memoization paired with atomic DB claiming for daily AI limit owner
/// notices (`ProjectAiDailyLimitOwnerNotice.toldOn`).
#[derive(Debug, Default)]
pub struct DailyLimitNoticeTracker {
    told_on: Mutex<HashMap<(Uuid, ProjectAiDailyLimit), DateTime<Utc>>>,
}

impl DailyLimitNoticeTracker {
    /// Creates an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Writes down that the project's owners are owed an email that `status.reached_limit` stopped
    /// AI, if nobody has today. Never fails the caller.
    pub async fn notify_if_first_today(
        &self,
        projects: &dyn ProjectAiStore,
        project_id: Uuid,
        status: &ProjectAiDailyLimitStatus,
        last_reached_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> ProjectAiDailyLimitNoticeOutcome {
        let Some(reached) = AiDailyLimitNotice::of(project_id, status) else {
            return ProjectAiDailyLimitNoticeOutcome::NotReached;
        };
        let limit = reached.limit;
        let today = day_start(now);
        let key = (project_id, limit);

        let already_today = {
            let guard = self.told_on.lock();
            guard.get(&key).copied() == Some(today)
        } || last_reached_at.is_some_and(|at| at >= today);

        if already_today {
            self.remember(key, today);
            return ProjectAiDailyLimitNoticeOutcome::AlreadyTold;
        }

        let claimed = match projects.mark_ai_daily_limit_reached(&reached, now).await {
            Ok(claimed) => claimed,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    ?limit,
                    %error,
                    "AI: could not claim daily AI limit owner notice."
                );
                return ProjectAiDailyLimitNoticeOutcome::Failed;
            }
        };

        self.remember(key, today);
        if claimed {
            ProjectAiDailyLimitNoticeOutcome::Owed
        } else {
            ProjectAiDailyLimitNoticeOutcome::AlreadyTold
        }
    }

    fn remember(&self, key: (Uuid, ProjectAiDailyLimit), today: DateTime<Utc>) {
        let mut guard = self.told_on.lock();
        if guard.len() >= MAX_REMEMBERED_DAYS {
            guard.retain(|_, &mut remembered_day| remembered_day == today);
            if guard.len() >= MAX_REMEMBERED_DAYS {
                guard.clear();
            }
        }
        guard.insert(key, today);
    }
}

#[cfg(test)]
#[path = "notifications_tests.rs"]
mod coverage_tests;

#[cfg(test)]
mod debug_redaction_tests {
    use super::OperatorSlackMessage;

    #[test]
    fn operator_slack_message_redacts_webhook_url_in_debug() {
        let msg = OperatorSlackMessage {
            webhook_url: "https://hooks.slack.com/services/T0/B0/SECRET_HOOK_21434".to_string(),
            text: "Refilled".to_string(),
            about: "AI balance refill".to_string(),
            project_id: None,
        };
        let rendered = format!("{msg:?}");
        assert!(rendered.contains("webhook_url: \"[REDACTED]\""));
        assert!(!rendered.contains("SECRET_HOOK_21434"));
    }
}
