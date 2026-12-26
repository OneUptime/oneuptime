//! The words an SLO's evaluation writes in the SLO's feed and posts to its workspace rules'
//! channels (Node's `SloFeedMarkdown`, `SloStatusColor` and the feed items of
//! `Slo:EvaluateSlos`), and the feed item writer itself
//! (`ServiceLevelObjectiveFeedService.createServiceLevelObjectiveFeedItem`).
//!
//! Every value in an item is placed as text ([`FeedMarkdown::template`], Node's `mdText`):
//! feed items render without the viewer's safe mode, and SLO, tier and rule names are the
//! project's own. An item is its line and its details ([`SloFeedMarkdownParts`]); the feed
//! stores them as its two Markdown columns ([`to_slo_feed_markdown`]) and a Slack, Microsoft
//! Teams or Mattermost message posts the same parts as one message
//! ([`slo_feed_chat_markdown`]), so the feed and a channel say a change in the same words.
//!
//! These words are English, as Node's: the server words a team's own feed items and
//! messages in English (`rust/locales/README.md`).

use chrono::{DateTime, Utc};
use ou_db_pg::PgService;
use ou_markdown::{neutralize_chat_control_sequences, FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{
    create_feed_item, labelled_markdown_link, record_markdown_link, FeedItem, FeedTable,
};
use ou_model_hooks::DashboardUrl;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The SLO's feed (`ServiceLevelObjectiveFeed`).
pub const SLO_FEED: FeedTable = FeedTable {
    table: "ServiceLevelObjectiveFeed",
    record_column: "serviceLevelObjectiveId",
    event_type_column: "serviceLevelObjectiveFeedEventType",
};

/// `ServiceLevelObjectiveFeedEventType.StatusChanged`.
pub const STATUS_CHANGED: &str = "StatusChanged";
/// `ServiceLevelObjectiveFeedEventType.BurnRateAlertRaised`.
pub const BURN_RATE_ALERT_RAISED: &str = "BurnRateAlertRaised";
/// `ServiceLevelObjectiveFeedEventType.BurnRateAlertResolved`.
pub const BURN_RATE_ALERT_RESOLVED: &str = "BurnRateAlertResolved";
/// `ServiceLevelObjectiveFeedEventType.BurnRateIncidentDeclared`.
pub const BURN_RATE_INCIDENT_DECLARED: &str = "BurnRateIncidentDeclared";
/// `ServiceLevelObjectiveFeedEventType.BurnRateIncidentResolved`.
pub const BURN_RATE_INCIDENT_RESOLVED: &str = "BurnRateIncidentResolved";
/// `ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyTierChanged`.
pub const ERROR_BUDGET_POLICY_TIER_CHANGED: &str = "ErrorBudgetPolicyTierChanged";
/// `ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyAlertRaised`.
pub const ERROR_BUDGET_POLICY_ALERT_RAISED: &str = "ErrorBudgetPolicyAlertRaised";
/// `ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyAlertResolved`.
pub const ERROR_BUDGET_POLICY_ALERT_RESOLVED: &str = "ErrorBudgetPolicyAlertResolved";
/// `ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyIncidentDeclared`.
pub const ERROR_BUDGET_POLICY_INCIDENT_DECLARED: &str = "ErrorBudgetPolicyIncidentDeclared";
/// `ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyIncidentResolved`.
pub const ERROR_BUDGET_POLICY_INCIDENT_RESOLVED: &str = "ErrorBudgetPolicyIncidentResolved";
/// `ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyDeploymentsFrozen`.
pub const ERROR_BUDGET_POLICY_DEPLOYMENTS_FROZEN: &str = "ErrorBudgetPolicyDeploymentsFrozen";
/// `ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyDeploymentsAllowed`.
pub const ERROR_BUDGET_POLICY_DEPLOYMENTS_ALLOWED: &str = "ErrorBudgetPolicyDeploymentsAllowed";

/// `BrandColors.Green`.
pub const GREEN: &str = "#2ab57d";
/// `BrandColors.Yellow`.
pub const YELLOW: &str = "#ffbf53";
/// `BrandColors.Red`.
pub const RED: &str = "#fd625e";
/// `BrandColors.Blue500`.
pub const BLUE_500: &str = "#3b82f6";
/// `BrandColors.Gray500`.
pub const GRAY_500: &str = "#6b7280";
/// `BrandColors.Red500`.
pub const RED_500: &str = "#ef4444";
/// `BrandColors.Green500`.
pub const GREEN_500: &str = "#22c55e";

/// `SloStatus.Healthy`.
pub const HEALTHY: &str = "Healthy";
/// `SloStatus.AtRisk`.
pub const AT_RISK: &str = "At Risk";
/// `SloStatus.BudgetExhausted`.
pub const BUDGET_EXHAUSTED: &str = "Budget Exhausted";
/// `SloStatus.Waiting`.
pub const WAITING: &str = "Waiting";
/// `SloStatus.Misconfigured`.
pub const MISCONFIGURED: &str = "Misconfigured";
/// `SloStatus.Paused`.
pub const PAUSED: &str = "Paused";

/// Whether `status` measures nothing (`isSloUnmeasuredStatus`): Waiting, Misconfigured or
/// Paused, which guards set and the budget never does.
pub fn is_unmeasured_status(status: &str) -> bool {
    matches!(status, WAITING | MISCONFIGURED | PAUSED)
}

/// The colour of a status's feed item (`getSloStatusColor`), as its pill draws it.
pub fn slo_status_color(status: &str) -> &'static str {
    match status {
        HEALTHY => GREEN,
        AT_RISK => YELLOW,
        BUDGET_EXHAUSTED => RED,
        WAITING => BLUE_500,
        _ => GRAY_500,
    }
}

/// The colour of a tier change's item (`getSloPolicyTierColor`): green for no tier, red for
/// a tier at 0% and yellow for any other.
pub fn policy_tier_color(tier: Option<&SloFeedPolicyTier>) -> &'static str {
    match tier {
        None => GREEN,
        Some(tier) => match read_policy_tier_threshold(tier.threshold_percentage) {
            Some(threshold) if threshold <= 0.0 => RED,
            _ => YELLOW,
        },
    }
}

/// The colour of a deploy gate flip's item (`getSloDeploymentGateColor`).
pub fn deployment_gate_color(is_allowed: bool) -> &'static str {
    if is_allowed {
        GREEN
    } else {
        RED
    }
}

/// `Math.round`: the integer closest to `value`, the one towards +∞ of two equally close.
pub fn js_round(value: f64) -> f64 {
    let rounded = value.round();
    if (rounded - value).abs() == 0.5 {
        value.ceil()
    } else {
        rounded
    }
}

/// `value` rounded for reading to at most `maximum_fraction_digits` decimals, as
/// JavaScript prints it (`formatSloFeedNumber`): `-0` reads `0`, and a value that is not a
/// number reads `0`.
pub fn format_slo_feed_number(value: f64, maximum_fraction_digits: i32) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let factor = 10f64.powi(maximum_fraction_digits);
    let rounded = js_round(value * factor) / factor;
    if rounded == 0.0 {
        return "0".to_string();
    }
    format!("{rounded}")
}

/// `formatSloFeedPercent`: `12.5%`.
pub fn format_slo_feed_percent(value: f64, maximum_fraction_digits: i32) -> String {
    format!(
        "{}%",
        format_slo_feed_number(value, maximum_fraction_digits)
    )
}

pub(crate) fn pluralize(count: &str, singular: &str) -> String {
    if count == "1" {
        format!("{count} {singular}")
    } else {
        format!("{count} {singular}s")
    }
}

/// `formatSloFeedMinutes`: a window in the unit people think it in - `1 hour`, `6 hours`,
/// `3 days`, `90 minutes`.
pub fn format_slo_feed_minutes(minutes: f64) -> MarkdownText {
    if !minutes.is_finite() {
        return FeedMarkdown::template(&["_not set_"], &[]);
    }
    let words = if minutes != 0.0 && minutes % 1440.0 == 0.0 {
        pluralize(&format_slo_feed_number(minutes / 1440.0, 2), "day")
    } else if minutes != 0.0 && minutes % 60.0 == 0.0 {
        pluralize(&format_slo_feed_number(minutes / 60.0, 2), "hour")
    } else {
        pluralize(&format_slo_feed_number(minutes, 2), "minute")
    };
    text(&words)
}

/// `formatSloFeedDuration`: an error budget in the unit a person says it in, unsigned -
/// seconds under a minute, minutes up to two hours, then hours, then days.
pub fn format_slo_feed_duration(seconds: f64) -> String {
    let seconds = if seconds.is_finite() {
        seconds.abs()
    } else {
        0.0
    };
    if seconds < 60.0 {
        pluralize(&format_slo_feed_number(seconds, 0), "second")
    } else if seconds < 2.0 * 60.0 * 60.0 {
        pluralize(&format_slo_feed_number(seconds / 60.0, 0), "minute")
    } else if seconds < 48.0 * 60.0 * 60.0 {
        pluralize(&format_slo_feed_number(seconds / 3600.0, 1), "hour")
    } else {
        pluralize(&format_slo_feed_number(seconds / 86400.0, 1), "day")
    }
}

/// `formatRequestCount`: whole requests, grouped by thousands (`1,234`), unsigned; empty for
/// a value that is not a number.
pub fn format_request_count(count: f64) -> String {
    if !count.is_finite() {
        return String::new();
    }
    let digits = format!("{}", js_round(count.abs()));
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// A template's number (`formatTemplateNumber`): two decimals at most, as JavaScript prints
/// it; empty for a value that is not a number.
pub fn format_template_number(value: f64) -> String {
    if !value.is_finite() {
        return String::new();
    }
    format_js_number(js_round(value * 100.0) / 100.0)
}

/// `formatDurationCompact`: the two largest units of `seconds` (unsigned, floored) that are
/// not zero - `2d 5h`, `45m 36s` - and `0s` for none.
pub fn format_duration_compact(seconds: f64) -> String {
    let mut remaining = if seconds.is_finite() {
        seconds.abs().floor()
    } else {
        0.0
    };
    let mut parts = Vec::new();
    for (suffix, unit) in [("d", 86_400.0), ("h", 3_600.0), ("m", 60.0), ("s", 1.0)] {
        if parts.len() >= 2 {
            break;
        }
        let count = (remaining / unit).floor();
        if count <= 0.0 {
            continue;
        }
        parts.push(format!("{}{suffix}", format_js_number(count)));
        remaining -= count * unit;
    }
    if parts.is_empty() {
        return "0s".to_string();
    }
    parts.join(" ")
}

/// `formatBudgetDuration`: a budget in seconds, compact and signed (`-45m 36s` once spent);
/// empty for a value that is not a number.
pub fn format_budget_duration(seconds: f64) -> String {
    if !seconds.is_finite() {
        return String::new();
    }
    let duration = format_duration_compact(seconds);
    if seconds < 0.0 && duration != "0s" {
        return format!("-{duration}");
    }
    duration
}

/// `formatTemplateRequestBudget`: `1234 failed requests`, signed once spent.
pub fn format_template_request_budget(budget: &SloFeedRequestBudget) -> String {
    let text = format_request_budget(budget);
    if text.is_empty() {
        return text;
    }
    if js_round(budget.remaining_events) < 0.0 {
        format!("-{text}")
    } else {
        text
    }
}

/// A request or metric SLO's budget, in the bad events it has left (`SloFeedRequestBudget`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloFeedRequestBudget {
    /// The SLO's SLI type (`Request Success`, `Request Latency`, `Metric`).
    pub sli_type: String,
    /// The bad events it has left; negative once spent.
    pub remaining_events: f64,
}

/// `formatRequestBudget`: `1,234 failed requests`, `1 slow request`, `12 bad events`,
/// unsigned; empty for a count that is not a number.
pub fn format_request_budget(budget: &SloFeedRequestBudget) -> String {
    let count = format_request_count(budget.remaining_events);
    if count.is_empty() {
        return count;
    }
    if budget.sli_type == "Metric" {
        let noun = if count == "1" { "event" } else { "events" };
        return format!("{count} bad {noun}");
    }
    let kind = if budget.sli_type == "Request Latency" {
        "slow"
    } else {
        "failed"
    };
    let noun = if count == "1" { "request" } else { "requests" };
    format!("{count} {kind} {noun}")
}

/// `getSloFeedBudgetRemainingDetail`: `**Error budget remaining**: 62% (12 minutes)`, in
/// requests for a request SLO, and `(over budget by ...)` once it is spent.
pub fn budget_remaining_detail(
    remaining_percentage: f64,
    remaining_seconds: f64,
    request_budget: Option<&SloFeedRequestBudget>,
) -> MarkdownText {
    let (remaining, amount) = match request_budget {
        Some(budget) => (budget.remaining_events, format_request_budget(budget)),
        None => (
            remaining_seconds,
            format_slo_feed_duration(remaining_seconds),
        ),
    };
    let percent = format_slo_feed_percent(remaining_percentage, 2);
    if remaining < 0.0 {
        FeedMarkdown::template(
            &["**Error budget remaining**: ", " (over budget by ", ")"],
            &[MarkdownArg::Text(&percent), MarkdownArg::Text(&amount)],
        )
    } else {
        FeedMarkdown::template(
            &["**Error budget remaining**: ", " (", ")"],
            &[MarkdownArg::Text(&percent), MarkdownArg::Text(&amount)],
        )
    }
}

/// `value`, placed as a sentence's text (`mdText\`${value}\``).
pub fn text(value: &str) -> MarkdownText {
    FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(value)])
}

/// An item's parts: its line, the details its More Information lists, a paragraph each,
/// and last the team's agreement for the tier the SLO entered, as they wrote it
/// (`SloFeedMarkdownParts`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SloFeedMarkdownParts {
    /// The item's line.
    pub feed_info: MarkdownText,
    /// Its details.
    pub details: Vec<MarkdownText>,
    /// The agreement ("what we do"), when the item has one.
    pub what_we_do: Option<String>,
}

/// The line over the agreement.
const WHAT_WE_DO_HEADING: &str = "**What we do**:";

fn what_we_do_heading() -> MarkdownText {
    FeedMarkdown::template(&[WHAT_WE_DO_HEADING], &[])
}

/// The item as the feed stores it (`toSloFeedMarkdown`): its line, and its details then
/// the agreement as it was written, a paragraph each.
pub fn to_slo_feed_markdown(parts: &SloFeedMarkdownParts) -> (String, String) {
    let heading = what_we_do_heading();
    let agreement = parts.what_we_do.as_deref().map(FeedMarkdown::as_markdown);
    let mut items: Vec<MarkdownArg<'_>> = parts.details.iter().map(MarkdownArg::from).collect();
    if let Some(agreement) = agreement.as_ref() {
        items.push(MarkdownArg::from(&heading));
        items.push(MarkdownArg::from(agreement));
    }
    (
        parts.feed_info.as_str().to_string(),
        FeedMarkdown::join(&items, "\n\n").into_string(),
    )
}

/// The item as one chat message (`getSloFeedChatMarkdown`): its line, its details, then
/// the agreement with every chat mention in it broken and its `data:` images as their alt
/// text.
pub fn slo_feed_chat_markdown(parts: &SloFeedMarkdownParts) -> MarkdownText {
    let heading = what_we_do_heading();
    let agreement = parts.what_we_do.as_deref().map(|what_we_do| {
        FeedMarkdown::as_chat_markdown(&neutralize_chat_control_sequences(what_we_do))
    });
    let mut items: Vec<MarkdownArg<'_>> = vec![MarkdownArg::from(&parts.feed_info)];
    items.extend(parts.details.iter().map(MarkdownArg::from));
    if let Some(agreement) = agreement.as_ref() {
        items.push(MarkdownArg::from(&heading));
        items.push(MarkdownArg::from(agreement));
    }
    FeedMarkdown::join(&items, "\n\n")
}

/// The emoji a status's line opens with (`getSloStatusEmoji`).
pub fn slo_status_emoji(status: &str) -> &'static str {
    match status {
        HEALTHY => "🟢",
        AT_RISK => "🟡",
        BUDGET_EXHAUSTED => "🔴",
        PAUSED => "⏸️",
        WAITING => "⏳",
        _ => "⚠️",
    }
}

/// The numbers behind a status, for its item and its channel post
/// (`SloFeedStatusMeasurement`).
#[derive(Debug, Clone, PartialEq)]
pub struct SloFeedStatusMeasurement {
    /// The SLI over the window.
    pub sli_percentage: f64,
    /// The target.
    pub target_percentage: f64,
    /// The budget left, in percent.
    pub error_budget_remaining_percentage: f64,
    /// The budget left, in seconds (signed).
    pub error_budget_remaining_seconds: f64,
    /// A request SLO's budget, said in requests instead of the seconds.
    pub request_budget: Option<SloFeedRequestBudget>,
    /// The current burn rate.
    pub current_burn_rate: f64,
    /// The window the current burn rate is read over.
    pub current_burn_rate_window_in_minutes: f64,
    /// The at-risk threshold.
    pub at_risk_threshold_percentage: f64,
}

/// The StatusChanged item's parts (`getSloStatusChangedFeedParts`): the transition, with the
/// numbers behind it, or for a guard the reason there are none.
pub fn status_changed_feed_parts(
    slo_markdown_link: &MarkdownText,
    previous_status: Option<&str>,
    new_status: &str,
    measurement: Option<&SloFeedStatusMeasurement>,
    reason: Option<&str>,
) -> SloFeedMarkdownParts {
    let previous = previous_status.filter(|s| !s.is_empty());
    let mut details = vec![FeedMarkdown::template(
        &["**Status**: ", " → ", ""],
        &[
            MarkdownArg::Text(previous.unwrap_or("Not evaluated yet")),
            MarkdownArg::Text(new_status),
        ],
    )];
    if let Some(reason) = reason.filter(|r| !r.is_empty()) {
        details.push(FeedMarkdown::template(
            &["**Why**: ", ""],
            &[MarkdownArg::Text(reason)],
        ));
    }
    if let Some(m) = measurement {
        // Four decimals on the SLI: an SLI that rounds up to its own target would read as
        // healthy when it is not.
        let sli = format_slo_feed_percent(m.sli_percentage, 4);
        let target = format_slo_feed_percent(m.target_percentage, 3);
        details.push(FeedMarkdown::template(
            &["**SLI**: ", " against a ", " target"],
            &[MarkdownArg::Text(&sli), MarkdownArg::Text(&target)],
        ));
        details.push(budget_remaining_detail(
            m.error_budget_remaining_percentage,
            m.error_budget_remaining_seconds,
            m.request_budget.as_ref(),
        ));
        let burn = format_slo_feed_number(m.current_burn_rate, 2);
        let window = format_slo_feed_minutes(m.current_burn_rate_window_in_minutes);
        details.push(FeedMarkdown::template(
            &["**Current burn rate**: ", "x over the last ", ""],
            &[MarkdownArg::Text(&burn), MarkdownArg::Markdown(&window)],
        ));
        let threshold = format_slo_feed_percent(m.at_risk_threshold_percentage, 2);
        details.push(FeedMarkdown::template(
            &["**At-risk threshold**: ", " of the error budget remaining"],
            &[MarkdownArg::Text(&threshold)],
        ));
    }
    if is_unmeasured_status(new_status) {
        details.push(FeedMarkdown::template(
            &[
                "While the SLO is ",
                ", its SLI and error budget are not recalculated and its burn rate rules do not fire. Any burn rate alerts and incidents its rules had open were resolved.",
            ],
            &[MarkdownArg::Text(new_status)],
        ));
    }
    let was = match previous {
        Some(previous) => FeedMarkdown::template(&[" (was ", ")"], &[MarkdownArg::Text(previous)]),
        None => MarkdownText::default(),
    };
    SloFeedMarkdownParts {
        feed_info: FeedMarkdown::template(
            &["", " ", " is now **", "**", "."],
            &[
                MarkdownArg::Text(slo_status_emoji(new_status)),
                MarkdownArg::Markdown(slo_markdown_link),
                MarkdownArg::Text(new_status),
                MarkdownArg::Markdown(&was),
            ],
        ),
        details,
        what_we_do: None,
    }
}

/// A tier's threshold as a number a tier can have (`readSloPolicyTierThreshold`): 0 to 100.
pub fn read_policy_tier_threshold(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
}

/// `formatSloPolicyTierThreshold`: `25%`, two decimals at most; empty for a threshold that
/// is not one.
pub fn format_policy_tier_threshold(value: Option<f64>) -> String {
    match read_policy_tier_threshold(value) {
        Some(threshold) => format!("{}%", format_js_number(js_round(threshold * 100.0) / 100.0)),
        None => String::new(),
    }
}

/// A number as JavaScript's `String(number)` prints it, `-0` as `0`.
pub fn format_js_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    format!("{value}")
}

/// A tier of the SLO's error budget policy, as the feed shows it (`SloFeedPolicyTier`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SloFeedPolicyTier {
    /// Its name.
    pub name: String,
    /// Its threshold, in percent of the budget left.
    pub threshold_percentage: Option<f64>,
    /// The team's agreement for it.
    pub what_we_do: Option<String>,
}

/// What an evaluation did to the deploy gate (`SloFeedDeploymentGate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SloFeedDeploymentGate {
    /// Whether deployments are allowed after it.
    pub is_allowed: bool,
    /// Whether that flipped.
    pub has_changed: bool,
}

const DEPLOYMENTS_FROZEN_DETAIL: &str = "**Deployments**: allowed → frozen";
const DEPLOYMENTS_ALLOWED_DETAIL: &str = "**Deployments**: frozen → allowed";
const DEPLOYMENTS_STILL_FROZEN_DETAIL: &str = "**Deployments**: still frozen";

fn literal(markdown: &'static str) -> MarkdownText {
    FeedMarkdown::template(&[markdown], &[])
}

/// A tier change's item (`getSloPolicyTierChangedFeedParts`): the tier left, the tier
/// entered and its agreement, and what the change did to the deploy gate.
/// Inputs for building policy-tier-change SLO feed markdown parts.
#[derive(Debug, Clone, Copy)]
pub struct PolicyTierChangedFeedInput<'a> {
    /// Pre-escaped markdown link to the SLO.
    pub slo_markdown_link: &'a MarkdownText,
    /// Name of the previous active policy tier, if any.
    pub previous_tier_name: Option<&'a str>,
    /// Newly entered policy tier, if any.
    pub new_tier: Option<&'a SloFeedPolicyTier>,
    /// Whether the tier transition is an escalation (worsening).
    pub is_escalation: bool,
    /// Remaining error budget percentage.
    pub error_budget_remaining_percentage: f64,
    /// Remaining error budget in seconds.
    pub error_budget_remaining_seconds: f64,
    /// Optional request-based error budget summary.
    pub request_budget: Option<&'a SloFeedRequestBudget>,
    /// Optional deployment gate state and transition flag.
    pub deployments: Option<SloFeedDeploymentGate>,
}

/// Builds markdown feed parts for a policy tier transition.
pub fn policy_tier_changed_feed_parts(
    input: &PolicyTierChangedFeedInput<'_>,
) -> SloFeedMarkdownParts {
    let &PolicyTierChangedFeedInput {
        slo_markdown_link,
        previous_tier_name,
        new_tier,
        is_escalation,
        error_budget_remaining_percentage,
        error_budget_remaining_seconds,
        request_budget,
        deployments,
    } = input;
    let previous_name = previous_tier_name.map(str::trim).unwrap_or_default();
    let new_name = new_tier.map(|t| t.name.trim()).unwrap_or_default();

    let mut feed_info = match new_tier {
        None if !previous_name.is_empty() => FeedMarkdown::template(
            &[
                "✅ ",
                " left the **",
                "** tier of its error budget policy: its error budget is above every tier again.",
            ],
            &[
                MarkdownArg::Markdown(slo_markdown_link),
                MarkdownArg::Text(previous_name),
            ],
        ),
        None => FeedMarkdown::template(
            &["✅ ", " is in no tier of its error budget policy."],
            &[MarkdownArg::Markdown(slo_markdown_link)],
        ),
        Some(_) => {
            let was = if previous_name.is_empty() {
                MarkdownText::default()
            } else {
                FeedMarkdown::template(&[" (was **", "**)"], &[MarkdownArg::Text(previous_name)])
            };
            let literals: [&str; 4] = if is_escalation {
                [
                    "📉 ",
                    " entered the **",
                    "** tier of its error budget policy",
                    ".",
                ]
            } else {
                [
                    "📈 ",
                    " recovered to the **",
                    "** tier of its error budget policy",
                    ".",
                ]
            };
            FeedMarkdown::template(
                &literals,
                &[
                    MarkdownArg::Markdown(slo_markdown_link),
                    MarkdownArg::Text(new_name),
                    MarkdownArg::Markdown(&was),
                ],
            )
        }
    };
    if let Some(gate) = deployments.filter(|g| g.has_changed) {
        let tail = if gate.is_allowed {
            " Deployments are allowed again."
        } else {
            " Deployments are frozen."
        };
        feed_info = FeedMarkdown::template(&["", tail], &[MarkdownArg::Markdown(&feed_info)]);
    }

    let mut details = vec![FeedMarkdown::template(
        &["**Error budget policy tier**: ", " → ", ""],
        &[
            MarkdownArg::Text(if previous_name.is_empty() {
                "none"
            } else {
                previous_name
            }),
            MarkdownArg::Text(if new_name.is_empty() {
                "none"
            } else {
                new_name
            }),
        ],
    )];
    match deployments {
        Some(gate) if gate.has_changed => details.push(literal(if gate.is_allowed {
            DEPLOYMENTS_ALLOWED_DETAIL
        } else {
            DEPLOYMENTS_FROZEN_DETAIL
        })),
        Some(gate) if !gate.is_allowed => details.push(literal(DEPLOYMENTS_STILL_FROZEN_DETAIL)),
        _ => {}
    }
    details.push(budget_remaining_detail(
        error_budget_remaining_percentage,
        error_budget_remaining_seconds,
        request_budget,
    ));
    let mut what_we_do = None;
    if let Some(tier) = new_tier {
        let threshold = format_policy_tier_threshold(tier.threshold_percentage);
        if !threshold.is_empty() {
            details.push(FeedMarkdown::template(
                &[
                    "**Tier applies while**: the error budget left is at or below ",
                    "",
                ],
                &[MarkdownArg::Text(&threshold)],
            ));
        }
        what_we_do = tier
            .what_we_do
            .clone()
            .filter(|agreement| !agreement.trim().is_empty());
    }
    SloFeedMarkdownParts {
        feed_info,
        details,
        what_we_do,
    }
}

/// A deploy gate flip's item while the SLO stayed in its tier
/// (`getSloDeploymentGateChangedFeedParts`).
pub fn deployment_gate_changed_feed_parts(
    slo_markdown_link: &MarkdownText,
    tier_name: &str,
    is_allowed: bool,
    error_budget_remaining_percentage: f64,
    error_budget_remaining_seconds: f64,
    request_budget: Option<&SloFeedRequestBudget>,
) -> SloFeedMarkdownParts {
    let tier_name = tier_name.trim();
    let link = MarkdownArg::Markdown(slo_markdown_link);
    let feed_info = match (is_allowed, tier_name.is_empty()) {
        (true, false) => FeedMarkdown::template(
            &[
                "🔓 Deployments of ",
                " are allowed again: its **",
                "** tier no longer freezes deployments.",
            ],
            &[link, MarkdownArg::Text(tier_name)],
        ),
        (true, true) => FeedMarkdown::template(
            &[
                "🔓 Deployments of ",
                " are allowed again: it is in no tier that freezes deployments.",
            ],
            &[link],
        ),
        (false, false) => FeedMarkdown::template(
            &[
                "🔒 Deployments of ",
                " are frozen: its **",
                "** tier now freezes deployments.",
            ],
            &[link, MarkdownArg::Text(tier_name)],
        ),
        (false, true) => FeedMarkdown::template(&["🔒 Deployments of ", " are frozen."], &[link]),
    };
    SloFeedMarkdownParts {
        feed_info,
        details: vec![
            literal(if is_allowed {
                DEPLOYMENTS_ALLOWED_DETAIL
            } else {
                DEPLOYMENTS_FROZEN_DETAIL
            }),
            FeedMarkdown::template(
                &["**Error budget policy tier**: ", ""],
                &[MarkdownArg::Text(if tier_name.is_empty() {
                    "none"
                } else {
                    tier_name
                })],
            ),
            budget_remaining_detail(
                error_budget_remaining_percentage,
                error_budget_remaining_seconds,
                request_budget,
            ),
        ],
        what_we_do: None,
    }
}

/// The SLO's page (`getSloLinkInDashboard`).
pub fn slo_link(dashboard_url: &DashboardUrl, project_id: Uuid, slo_id: Uuid) -> String {
    dashboard_url.add_route(&format!("/{project_id}/slos/{slo_id}"))
}

/// `[SLO <name>](<its page>)` (`getSloMarkdownLink`), `[SLO](...)` for a blank name.
pub fn slo_markdown_link(
    dashboard_url: &DashboardUrl,
    project_id: Uuid,
    slo_id: Uuid,
    slo_name: &str,
) -> MarkdownText {
    let link = slo_link(dashboard_url, project_id, slo_id);
    let name = slo_name.trim();
    if name.is_empty() {
        labelled_markdown_link("SLO", &link)
    } else {
        record_markdown_link("SLO", name, &link)
    }
}

/// Fields for persisting one SLO feed item row.
#[derive(Debug, Clone)]
pub struct SloFeedItemInput<'a> {
    /// Project UUID.
    pub project_id: Uuid,
    /// SLO UUID.
    pub slo_id: Uuid,
    /// Feed event type string.
    pub event_type: &'a str,
    /// Display color hex code.
    pub display_color: &'a str,
    /// Primary feed message markdown.
    pub feed_info_in_markdown: String,
    /// Secondary details markdown.
    pub more_information_in_markdown: String,
    /// Timestamp when the event occurred.
    pub posted_at: DateTime<Utc>,
}

/// One item of the SLO's feed, written by OneUptime with no acting user at the
/// evaluation's clock (`createServiceLevelObjectiveFeedItem`). Never fails: what cannot be
/// written is logged, and the evaluation goes on.
pub async fn post_slo_feed_item(service: &PgService, item: SloFeedItemInput<'_>) -> bool {
    let SloFeedItemInput {
        project_id,
        slo_id,
        event_type,
        display_color,
        feed_info_in_markdown,
        more_information_in_markdown,
        posted_at,
    } = item;
    create_feed_item(
        service,
        SLO_FEED,
        FeedItem {
            record_id: slo_id.to_string(),
            project_id: project_id.to_string(),
            event_type: event_type.to_string(),
            feed_info_in_markdown,
            more_information_in_markdown: Some(more_information_in_markdown),
            display_color: Some(display_color.to_string()),
            posted_at: Some(posted_at.to_rfc3339()),
            ..FeedItem::default()
        },
    )
    .await
    .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> MarkdownText {
        slo_markdown_link(
            &DashboardUrl::new(true, "oneuptime.test"),
            Uuid::nil(),
            Uuid::max(),
            "Checkout",
        )
    }

    #[test]
    fn numbers_read_as_javascript_prints_them() {
        assert_eq!(format_slo_feed_number(95.833_333, 4), "95.8333");
        assert_eq!(format_slo_feed_number(100.0, 2), "100");
        assert_eq!(format_slo_feed_number(-0.001, 2), "0");
        assert_eq!(format_slo_feed_number(f64::NAN, 2), "0");
        assert_eq!(format_slo_feed_number(2.5, 0), "3");
        assert_eq!(format_slo_feed_number(-2.5, 0), "-2");
        assert_eq!(format_slo_feed_percent(99.9, 3), "99.9%");
        assert_eq!(format_request_count(1234.4), "1,234");
        assert_eq!(format_request_count(-1_234_567.0), "1,234,567");
        assert_eq!(format_request_count(12.0), "12");
    }

    #[test]
    fn a_budget_reads_compact_and_signed() {
        assert_eq!(format_budget_duration(-2736.0), "-45m 36s");
        assert_eq!(format_budget_duration(2.0 * 86_400.0 + 30.0), "2d 30s");
        assert_eq!(format_budget_duration(-0.4), "0s");
        assert_eq!(format_budget_duration(f64::NAN), "");
        assert_eq!(format_template_number(4.166_98), "4.17");
        assert_eq!(format_template_number(60.0), "60");
        assert_eq!(format_template_number(f64::NAN), "");
        let budget = SloFeedRequestBudget {
            sli_type: "Request Latency".to_string(),
            remaining_events: -12.2,
        };
        assert_eq!(format_template_request_budget(&budget), "-12 slow requests");
    }

    #[test]
    fn durations_and_windows_read_in_their_units() {
        assert_eq!(format_slo_feed_duration(30.0), "30 seconds");
        assert_eq!(format_slo_feed_duration(-2736.0), "46 minutes");
        assert_eq!(format_slo_feed_duration(3.0 * 3600.0), "3 hours");
        assert_eq!(format_slo_feed_duration(3.0 * 86400.0), "3 days");
        assert_eq!(format_slo_feed_minutes(60.0).as_str(), "1 hour");
        assert_eq!(format_slo_feed_minutes(1440.0).as_str(), "1 day");
        assert_eq!(format_slo_feed_minutes(5.0).as_str(), "5 minutes");
    }

    #[test]
    fn a_status_change_says_the_transition_and_its_numbers() {
        let measurement = SloFeedStatusMeasurement {
            sli_percentage: 95.833_333,
            target_percentage: 99.0,
            error_budget_remaining_percentage: -316.666_67,
            error_budget_remaining_seconds: -2736.0,
            request_budget: None,
            current_burn_rate: 100.0,
            current_burn_rate_window_in_minutes: 60.0,
            at_risk_threshold_percentage: 20.0,
        };
        let parts = status_changed_feed_parts(
            &link(),
            Some(HEALTHY),
            BUDGET_EXHAUSTED,
            Some(&measurement),
            None,
        );
        assert_eq!(
            parts.feed_info.as_str(),
            "🔴 [SLO Checkout](https://oneuptime.test/dashboard/00000000-0000-0000-0000-000000000000/slos/ffffffff-ffff-ffff-ffff-ffffffffffff) is now **Budget Exhausted** (was Healthy)."
        );
        let (_, more) = to_slo_feed_markdown(&parts);
        assert!(
            more.contains("**Status**: Healthy → Budget Exhausted"),
            "{more}"
        );
        assert!(
            more.contains("**SLI**: 95.8333% against a 99% target"),
            "{more}"
        );
        assert!(more.contains("(over budget by 46 minutes)"), "{more}");
        assert!(
            more.contains("**Current burn rate**: 100x over the last 1 hour"),
            "{more}"
        );
    }

    #[test]
    fn a_guard_says_why_and_that_nothing_is_measured() {
        let parts = status_changed_feed_parts(
            &link(),
            None,
            MISCONFIGURED,
            None,
            Some("No monitors are attached to this SLO."),
        );
        assert!(parts.feed_info.as_str().starts_with("⚠️ [SLO Checkout]"));
        assert!(parts
            .feed_info
            .as_str()
            .ends_with(" is now **Misconfigured**."));
        let (_, more) = to_slo_feed_markdown(&parts);
        assert!(
            more.starts_with("**Status**: Not evaluated yet → Misconfigured"),
            "{more}"
        );
        assert!(
            more.contains("**Why**: No monitors are attached to this SLO."),
            "{more}"
        );
        assert!(more.contains("While the SLO is Misconfigured"), "{more}");
    }

    #[test]
    fn a_tier_change_carries_the_agreement_and_the_gate() {
        let tier = SloFeedPolicyTier {
            name: "Freeze".to_string(),
            threshold_percentage: Some(0.0),
            what_we_do: Some("Stop <!channel> releasing.".to_string()),
        };
        let parts = policy_tier_changed_feed_parts(&PolicyTierChangedFeedInput {
            slo_markdown_link: &link(),
            previous_tier_name: None,
            new_tier: Some(&tier),
            is_escalation: true,
            error_budget_remaining_percentage: -5.0,
            error_budget_remaining_seconds: -60.0,
            request_budget: None,
            deployments: Some(SloFeedDeploymentGate {
                is_allowed: false,
                has_changed: true,
            }),
        });
        assert!(parts.feed_info.as_str().starts_with("📉 [SLO Checkout]"));
        assert!(parts.feed_info.as_str().ends_with(
            " entered the **Freeze** tier of its error budget policy. Deployments are frozen."
        ));
        let (_, more) = to_slo_feed_markdown(&parts);
        assert!(
            more.contains("**Error budget policy tier**: none → Freeze"),
            "{more}"
        );
        assert!(more.contains(DEPLOYMENTS_FROZEN_DETAIL), "{more}");
        assert!(
            more.ends_with("**What we do**:\n\nStop <!channel> releasing."),
            "{more}"
        );
        let chat = slo_feed_chat_markdown(&parts);
        assert!(!chat.as_str().contains("<!channel>"), "{}", chat.as_str());
        assert_eq!(policy_tier_color(Some(&tier)), RED);
        assert_eq!(policy_tier_color(None), GREEN);
    }

    #[test]
    fn deployment_gate_and_policy_tier_variants_render_all_branches() {
        let req_budget = SloFeedRequestBudget {
            remaining_events: 120.0,
            sli_type: "RequestAvailability".to_string(),
        };

        // 1. All 4 branches of deployment_gate_changed_feed_parts
        let allowed_named = deployment_gate_changed_feed_parts(
            &link(),
            "Warn",
            true,
            45.0,
            600.0,
            Some(&req_budget),
        );
        assert!(allowed_named
            .feed_info
            .as_str()
            .contains("are allowed again: its **Warn** tier"));
        let (_, more_an) = to_slo_feed_markdown(&allowed_named);
        assert!(more_an.contains(DEPLOYMENTS_ALLOWED_DETAIL));
        assert!(more_an.contains("**Error budget policy tier**: Warn"));

        let allowed_blank =
            deployment_gate_changed_feed_parts(&link(), "  ", true, 100.0, 3600.0, None);
        assert!(allowed_blank
            .feed_info
            .as_str()
            .contains("in no tier that freezes deployments"));
        let (_, more_ab) = to_slo_feed_markdown(&allowed_blank);
        assert!(more_ab.contains("**Error budget policy tier**: none"));

        let frozen_named =
            deployment_gate_changed_feed_parts(&link(), "Critical", false, 0.0, 0.0, None);
        assert!(frozen_named
            .feed_info
            .as_str()
            .contains("are frozen: its **Critical** tier"));

        let frozen_blank =
            deployment_gate_changed_feed_parts(&link(), "", false, -2.0, -30.0, None);
        assert!(frozen_blank.feed_info.as_str().ends_with("are frozen."));

        // 2. slo_markdown_link with blank name falls back to [SLO](...)
        let dash_url = DashboardUrl::new(true, "oneuptime.test");
        let blank_link = slo_markdown_link(&dash_url, Uuid::nil(), Uuid::nil(), "   ");
        assert!(blank_link.as_str().starts_with("[SLO]("));

        // 3. policy_tier_changed_feed_parts: leaving tier, no previous tier, recovery, still frozen
        let left_tier = policy_tier_changed_feed_parts(&PolicyTierChangedFeedInput {
            slo_markdown_link: &link(),
            previous_tier_name: Some("Freeze"),
            new_tier: None,
            is_escalation: false,
            error_budget_remaining_percentage: 80.0,
            error_budget_remaining_seconds: 1800.0,
            request_budget: None,
            deployments: Some(SloFeedDeploymentGate {
                is_allowed: true,
                has_changed: true,
            }),
        });
        assert!(left_tier
            .feed_info
            .as_str()
            .contains("left the **Freeze** tier"));
        assert!(left_tier
            .feed_info
            .as_str()
            .ends_with("Deployments are allowed again."));

        let no_tier = policy_tier_changed_feed_parts(&PolicyTierChangedFeedInput {
            slo_markdown_link: &link(),
            previous_tier_name: None,
            new_tier: None,
            is_escalation: false,
            error_budget_remaining_percentage: 90.0,
            error_budget_remaining_seconds: 2000.0,
            request_budget: None,
            deployments: None,
        });
        assert!(no_tier
            .feed_info
            .as_str()
            .contains("is in no tier of its error budget policy."));

        let warn_tier = SloFeedPolicyTier {
            name: "Warn".to_string(),
            threshold_percentage: Some(50.0),
            what_we_do: None,
        };
        let recovered = policy_tier_changed_feed_parts(&PolicyTierChangedFeedInput {
            slo_markdown_link: &link(),
            previous_tier_name: Some("Freeze"),
            new_tier: Some(&warn_tier),
            is_escalation: false,
            error_budget_remaining_percentage: 25.0,
            error_budget_remaining_seconds: 500.0,
            request_budget: None,
            deployments: Some(SloFeedDeploymentGate {
                is_allowed: false,
                has_changed: false,
            }),
        });
        assert!(recovered
            .feed_info
            .as_str()
            .contains("recovered to the **Warn** tier"));
        assert!(recovered.feed_info.as_str().contains("(was **Freeze**)"));
        let (_, more_rec) = to_slo_feed_markdown(&recovered);
        assert!(more_rec.contains(DEPLOYMENTS_STILL_FROZEN_DETAIL));
    }

    #[tokio::test]
    async fn post_slo_feed_item_persists_row_in_live_pg() -> Result<(), Box<dyn std::error::Error>>
    {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let project_id = Uuid::new_v4();
        let slo_id = Uuid::new_v4();
        let slug = format!("slo-feed-{}", project_id.simple());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'SLO Feed Test', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(&slug)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective"
                 ("_id", "version", "projectId", "name", "slug", "targetPercentage", "windowDays", "windowType", "sliType", "sloStatus", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Checkout SLO', $3, 99.9, 30, 'Rolling', 'Monitor Uptime', 'Healthy', NOW(), NOW())"#,
        )
        .bind(slo_id)
        .bind(project_id)
        .bind(format!("checkout-slo-{}", slo_id.simple()))
        .execute(&pool)
        .await?;

        let posted = post_slo_feed_item(
            &service,
            SloFeedItemInput {
                project_id,
                slo_id,
                event_type: "StatusChanged",
                display_color: GREEN,
                feed_info_in_markdown: "SLO is healthy.".to_string(),
                more_information_in_markdown: "Details here.".to_string(),
                posted_at: Utc::now(),
            },
        )
        .await;
        assert!(posted, "post_slo_feed_item should persist feed row");

        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "ServiceLevelObjectiveFeed"
               WHERE "projectId" = $1 AND "serviceLevelObjectiveId" = $2"#,
        )
        .bind(project_id)
        .bind(slo_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(count, 1);
        Ok(())
    }
}
