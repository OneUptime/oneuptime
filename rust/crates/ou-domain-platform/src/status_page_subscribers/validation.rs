//! Subscriber contact validation, token checks, rate-limiting, and hooks.

use super::*;
use crate::data_observability::js::js_trim;
use crate::state::{PlatformDomainState, StatusPageSubscriberFull, StatusPageSubscriberPolicy};
use crate::PlatformError;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use ou_crypto::timing_safe_equal;
use ou_db_pg::{
    find_table, AuditEvent, InteractionProps, PgRow, RealtimeEvent, RecordChange,
    WorkflowTriggerEvent,
};
use ou_http_kit::{OutboundTarget, SsrfPolicy};
use ou_model_hooks::resource_defaults::{
    confirmation_link_sent_message, refused_resources_message, subscriber_phone,
};
use ou_notifications::smtp_egress::{HostResolver, SystemResolver};
use ou_security::subscriber_messages::{phone_line, webhook_address};
use ou_security::{
    count_client_request, sanitize_key_segment, seconds_until_window_end, window_index_for,
    ClientCounterSpec, FixedCounterSpec, RATE_LIMIT_TTL_MULTIPLIER,
};
use regex_automata::meta::Regex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;
use url::Url;
use uuid::Uuid;

// ============================================================================
// Pure Validation & Token Helpers
// ============================================================================

/// Returns `true` iff `value` matches `/^[0-9a-f]{64}$/`.
pub fn is_valid_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Constant-time token matcher matching Node's `StatusPageSubscriberUnsubscribeToken.matches`:
/// lowercases `presented`, accepts ONLY `/^[0-9a-f]{64}$/`, and always performs a
/// constant-time comparison against either the stored token or a 64-zero placeholder.
pub fn unsubscribe_token_matches(stored: Option<&str>, presented: &str) -> bool {
    let presented_norm = presented.trim().to_ascii_lowercase();
    let presented_valid = is_valid_hex_64(&presented_norm);
    let stored_norm = stored.map(|s| s.trim().to_ascii_lowercase());
    let stored_valid = stored_norm.as_deref().is_some_and(is_valid_hex_64);

    let lhs = if presented_valid {
        presented_norm.as_str()
    } else {
        PLACEHOLDER_HEX_64
    };
    let rhs = if stored_valid {
        stored_norm.as_deref().unwrap_or(PLACEHOLDER_HEX_64)
    } else {
        PLACEHOLDER_HEX_64
    };
    let equal = timing_safe_equal(lhs, rhs);
    presented_valid && stored_valid && equal
}

/// Whether `presented`, the code of a link that confirms a subscription, is the one the
/// subscription keeps (`StatusPageSubscriberConfirmationCode.matches`). A server that ran on Node
/// sent shorter ones than this server does, and their links work for a day too.
pub(super) fn confirmation_code_matches(kept: &str, presented: &str) -> bool {
    let presented = presented.trim().to_ascii_lowercase();
    !kept.is_empty() && timing_safe_equal(&presented, kept)
}

/// Whether a subscription keeps a code somebody could guess: Node sent six digits until October.
pub(super) fn is_short_confirmation_code(kept: &str) -> bool {
    (1..32).contains(&kept.len())
}

/// Normalizes a subscriber language (`"de-AT"` -> `Some("de")`, `"zh-Hant"` ->
/// `Some("zh-TW")`, `"zh"` -> `Some("zh-CN")`, `"nb"` -> `Some("no")`,
/// empty/null -> `None`), rejecting languages outside Node's exact 18
/// `READER_LANGUAGE_CODES` (`en`, `de`, `fr`, `es`, `it`, `pt`, `nl`, `da`,
/// `no`, `sv`, `ru`, `ja`, `ko`, `zh-CN`, `zh-TW`, `hi`, `fa`, `ar`).
pub fn normalize_subscriber_language(
    value: Option<&Value>,
) -> Result<Option<String>, PlatformError> {
    let Some(val) = value else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(raw) = val.as_str() else {
        return Err(PlatformError::BadData(
            UNSUPPORTED_SUBSCRIBER_LANGUAGE_MESSAGE.to_string(),
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let normalized = trimmed.replace('_', "-").to_ascii_lowercase();
    if normalized == "zh-tw"
        || normalized == "zh-hk"
        || normalized == "zh-mo"
        || normalized.starts_with("zh-hant")
    {
        return Ok(Some("zh-TW".to_string()));
    }
    if normalized == "zh" || normalized.starts_with("zh-") {
        return Ok(Some("zh-CN".to_string()));
    }
    let primary = normalized.split('-').next().unwrap_or_default();
    let canonical = match primary {
        "nb" | "nn" | "no" => "no",
        other => other,
    };
    if SUPPORTED_LANGUAGES.contains(&canonical) {
        Ok(Some(canonical.to_string()))
    } else {
        Err(PlatformError::BadData(
            UNSUPPORTED_SUBSCRIBER_LANGUAGE_MESSAGE.to_string(),
        ))
    }
}

pub(super) fn is_valid_email(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 254 || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

pub(super) fn is_valid_slack_webhook(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Ok(url) = Url::parse(trimmed) else {
        return false;
    };
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("hooks.slack.com"))
        && url.path().starts_with("/services/")
        && url.path().len() > "/services/".len()
}

pub(super) fn is_valid_teams_webhook(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Ok(url) = Url::parse(trimmed) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host.ends_with(".webhook.office.com")
        || host.ends_with(".logic.azure.com")
        || host.ends_with(".environment.api.powerplatform.com")
        || host.ends_with(".office365.com")
}

/// Refuses the webhook of a visitor signing up that is not on the public internet, whatever the
/// installation allows its own projects (SSRF guard, #6589).
pub(super) async fn validate_public_subscriber_webhook(raw: &str) -> Result<(), PlatformError> {
    check_public_webhook(raw, &SystemResolver).await
}

pub(super) async fn check_public_webhook(
    raw: &str,
    resolver: &dyn HostResolver,
) -> Result<(), PlatformError> {
    let invalid = || PlatformError::BadData("Invalid subscriber webhook URL.".to_string());
    let parsed = Url::parse(raw.trim()).map_err(|_| invalid())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(invalid());
    }
    let host = parsed.host_str().ok_or_else(invalid)?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    // A visitor is never told what DNS answered: anyone could find out from the page which names
    // the server's own network has.
    let policy = SsrfPolicy {
        opaque_errors: true,
        ..SsrfPolicy::default()
    };
    let target = OutboundTarget {
        label: "Webhook URL",
        policy: &policy,
        private_network_hint: " Use a webhook URL on the public internet.",
    };
    if target
        .written(host)
        .map_err(PlatformError::BadData)?
        .is_none()
    {
        target
            .found(host, resolver.resolve(host).await)
            .map_err(PlatformError::BadData)?;
    }
    Ok(())
}

/// Whether an existing subscription still holds its contact against a new subscribe
/// (`StatusPageSubscriberService.holdsItsContact`): active & confirmed, OR active &
/// unconfirmed while its 24h confirmation link is still valid.
pub fn holds_its_contact(sub: &StatusPageSubscriberFull, now: DateTime<Utc>) -> bool {
    if sub.record.is_unsubscribed {
        return false;
    }
    if sub.record.is_confirmed {
        return true;
    }
    match sub.created_at {
        Some(created_at) => created_at + Duration::hours(CONFIRMATION_LINK_TTL_HOURS) > now,
        None => true,
    }
}

#[derive(Debug, Clone)]
pub(super) enum SubscriberContact {
    Email(String),
    Phone(String),
    Slack {
        url: String,
        workspace: Option<String>,
    },
    Teams {
        url: String,
        workspace: Option<String>,
    },
    Webhook(String),
}

impl SubscriberContact {
    pub(super) fn channel(&self) -> &'static str {
        match self {
            Self::Email(_) => "email",
            Self::Phone(_) => "sms",
            Self::Slack { .. } => "slack",
            Self::Teams { .. } => "microsoft-teams",
            Self::Webhook(_) => "webhook",
        }
    }

    /// The contact that `column` of a subscriber holds, or none for any other column.
    pub(super) fn of_column(column: &str, text: &str) -> Option<Self> {
        let (url, workspace) = (text.to_string(), None);
        Some(match column {
            "subscriberEmail" => Self::Email(url),
            "subscriberPhone" => Self::Phone(url),
            "slackIncomingWebhookUrl" => Self::Slack { url, workspace },
            "microsoftTeamsIncomingWebhookUrl" => Self::Teams { url, workspace },
            "subscriberWebhook" => Self::Webhook(url),
            _ => return None,
        })
    }

    /// What a new subscription is told on this contact, if anything (Node's
    /// `getContactsMessagedOnCreate`): the link that confirms it, while an email address or a
    /// phone number is to confirm it; else that it is subscribed, when it `is_told`.
    pub(super) fn first_message(
        &self,
        is_confirmed: bool,
        is_told: bool,
    ) -> Option<SubscriberNotificationKind> {
        if !is_confirmed && matches!(self, Self::Email(_) | Self::Phone(_)) {
            return Some(SubscriberNotificationKind::Confirmation);
        }
        is_told.then_some(SubscriberNotificationKind::Subscribed)
    }

    /// The contacts `sub` is reached at.
    pub(super) fn all_of(sub: &StatusPageSubscriberFull) -> Vec<Self> {
        let slack = |url| Self::Slack {
            url,
            workspace: None,
        };
        let teams = |url| Self::Teams {
            url,
            workspace: None,
        };
        [
            sub.record.subscriber_email.clone().map(Self::Email),
            sub.subscriber_phone.clone().map(Self::Phone),
            sub.slack_incoming_webhook_url.clone().map(slack),
            sub.microsoft_teams_incoming_webhook_url.clone().map(teams),
            sub.subscriber_webhook.clone().map(Self::Webhook),
        ]
        .into_iter()
        .flatten()
        .filter(|contact| !contact.text().trim().is_empty())
        .collect()
    }

    /// The column of a subscriber that holds the contact.
    pub(super) fn column(&self) -> &'static str {
        match self {
            Self::Email(_) => "subscriberEmail",
            Self::Phone(_) => "subscriberPhone",
            Self::Slack { .. } => "slackIncomingWebhookUrl",
            Self::Teams { .. } => "microsoftTeamsIncomingWebhookUrl",
            Self::Webhook(_) => "subscriberWebhook",
        }
    }

    /// The contact as it is written.
    pub(super) fn text(&self) -> &str {
        match self {
            Self::Email(text)
            | Self::Phone(text)
            | Self::Slack { url: text, .. }
            | Self::Teams { url: text, .. }
            | Self::Webhook(text) => text,
        }
    }

    /// The contact in the form a subscription keeps it in, however it was typed: an email address
    /// in small letters, a phone number as it is dialled. Refused when it is neither.
    pub(super) fn into_kept(self) -> Result<Self, PlatformError> {
        let refused = |message: &str| PlatformError::BadData(message.to_string());
        match self {
            Self::Email(typed) if is_valid_email(&typed) => {
                Ok(Self::Email(typed.trim().to_lowercase()))
            }
            Self::Email(_) => Err(refused("Invalid email address.")),
            Self::Phone(typed) => subscriber_phone(&typed)
                .map(Self::Phone)
                .ok_or_else(|| refused("Invalid phone number.")),
            webhook => Ok(webhook),
        }
    }

    /// Refuses a visitor while one of `subscriptions`, all of this contact on one page, holds it
    /// (`assertContactNotHeld`). They are told that they are subscribed; or, while each that
    /// holds it waits for its confirmation, that a link to confirm was sent, and when they can
    /// ask for a new one.
    pub(super) fn assert_free(
        &self,
        subscriptions: &[&StatusPageSubscriberFull],
        now: DateTime<Utc>,
    ) -> Result<(), PlatformError> {
        let holds = |sub: &&&StatusPageSubscriberFull| holds_its_contact(sub, now);
        let holders: Vec<_> = subscriptions.iter().filter(holds).collect();
        if holders.is_empty() {
            return Ok(());
        }
        if holders.iter().any(|holder| holder.record.is_confirmed) {
            return Err(PlatformError::BadData(
                ALREADY_SUBSCRIBED_MESSAGE.to_string(),
            ));
        }
        let last_sent = holders.iter().filter_map(|holder| holder.created_at).max();
        let left = last_sent.map_or_else(Duration::zero, |sent| {
            sent + Duration::hours(CONFIRMATION_LINK_TTL_HOURS) - now
        });
        Err(PlatformError::TooManyRequests {
            message: confirmation_link_sent_message(self.column()).to_string(),
            retry_after_secs: u64::try_from(left.num_milliseconds())
                .unwrap_or_default()
                .div_ceil(1000),
        })
    }

    /// The contact as its sign-ups are counted (`getSignUpContacts`).
    pub(super) fn counted_as(&self) -> Result<SubscriberRateLimitContact, PlatformError> {
        use SubscriberRateLimitChannel::{MicrosoftTeams, Slack, Webhook};
        Ok(match self {
            Self::Email(address) => SubscriberRateLimitContact::for_email(address)?,
            Self::Phone(number) => SubscriberRateLimitContact::for_phone(number),
            Self::Slack { url, .. } => SubscriberRateLimitContact::for_webhook(Slack, url),
            Self::Teams { url, .. } => SubscriberRateLimitContact::for_webhook(MicrosoftTeams, url),
            Self::Webhook(url) => SubscriberRateLimitContact::for_webhook(Webhook, url),
        })
    }

    /// Whether `existing` is subscribed with this contact, however either is written.
    pub(super) fn matches_existing(&self, existing: &StatusPageSubscriberFull) -> bool {
        let is_same_url = |stored: Option<&str>, url: &str| {
            stored.is_some_and(|stored| webhook_address(stored) == webhook_address(url))
        };
        match self {
            Self::Email(e) => existing
                .record
                .subscriber_email
                .as_deref()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(e)),
            Self::Phone(p) => is_same_phone(existing.subscriber_phone.as_deref(), p),
            Self::Slack { url, .. } => {
                is_same_url(existing.slack_incoming_webhook_url.as_deref(), url)
            }
            Self::Teams { url, .. } => is_same_url(
                existing.microsoft_teams_incoming_webhook_url.as_deref(),
                url,
            ),
            Self::Webhook(w) => is_same_url(existing.subscriber_webhook.as_deref(), w),
        }
    }
}

/// Whether `stored` is the phone `number` is, however either is written
/// (`SubscriberContactKey.isSamePhone`).
pub(super) fn is_same_phone(stored: Option<&str>, number: &str) -> bool {
    let line = phone_line(number);
    !line.is_empty() && stored.is_some_and(|stored| phone_line(stored) == line)
}

/// Which subscription an unsubscribe link cancels, as its page and the team's notice say it
/// (Node's `StatusPageSubscriberUnsubscribe.describeContact`): its channel, as Node's
/// `StatusPageSubscriberUnsubscribeChannel` names it and the status page's unsubscribe page reads
/// it (`Email`, `SMS`, `Slack`, `MicrosoftTeams`, `Webhook`), and its contact on it - the email
/// address; the phone number, masked when `mask_phone`; the Slack or Microsoft Teams
/// workspace's name, empty without one; a webhook's host, never its URL, whose path can hold the
/// webhook's secret.
pub(super) fn describe_subscriber_contact(
    sub: &StatusPageSubscriberFull,
    mask_phone: bool,
) -> Option<(&'static str, String)> {
    let text = |value: Option<&str>| js_trim(value.unwrap_or_default()).to_string();
    let email = text(sub.record.subscriber_email.as_deref());
    if !email.is_empty() {
        return Some(("Email", email));
    }
    let phone = text(sub.subscriber_phone.as_deref());
    if !phone.is_empty() {
        let contact = if mask_phone {
            masked_phone(&phone)
        } else {
            phone
        };
        return Some(("SMS", contact));
    }
    let slack_workspace = text(sub.slack_workspace_name.as_deref());
    if !text(sub.slack_incoming_webhook_url.as_deref()).is_empty() || !slack_workspace.is_empty() {
        return Some(("Slack", slack_workspace));
    }
    let teams_workspace = text(sub.microsoft_teams_workspace_name.as_deref());
    if !text(sub.microsoft_teams_incoming_webhook_url.as_deref()).is_empty()
        || !teams_workspace.is_empty()
    {
        return Some(("MicrosoftTeams", teams_workspace));
    }
    let webhook = text(sub.subscriber_webhook.as_deref());
    if !webhook.is_empty() {
        return Some(("Webhook", url_host(&webhook)));
    }
    None
}

/// `phone` with every digit but the last four replaced by `•`, its `+` and spacing kept, so it
/// is recognisable only to its owner (Node's `StatusPageSubscriberUnsubscribe.maskPhone`).
pub(super) fn masked_phone(phone: &str) -> String {
    let digits = phone.chars().filter(char::is_ascii_digit).count();
    let mut seen = 0;
    phone
        .chars()
        .map(|c| {
            if !c.is_ascii_digit() {
                return c;
            }
            seen += 1;
            if seen + 4 > digits {
                c
            } else {
                '\u{2022}'
            }
        })
        .collect()
}

/// A URL's host, lowercased, as Node's `StatusPageSubscriberUnsubscribe.hostOf` reads it: no
/// scheme, credentials, port or path; empty for what is not a URL.
pub(super) static URL_HOST: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z][a-zA-Z0-9+.-]*://(?:[^@/?#]*@)?([^/?#:]+)").ok());

pub(super) fn url_host(url: &str) -> String {
    let Some(regex) = URL_HOST.as_ref() else {
        return String::new();
    };
    let mut captures = regex.create_captures();
    regex.captures(url, &mut captures);
    captures
        .get_group(1)
        .and_then(|span| url.get(span.range()))
        .map(str::to_lowercase)
        .unwrap_or_default()
}

pub(super) fn destination_of_subscriber(
    sub: &StatusPageSubscriberFull,
) -> Option<(&'static str, String)> {
    if let Some(e) = sub
        .record
        .subscriber_email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(("email", e.to_string()));
    }
    if let Some(p) = sub
        .subscriber_phone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(("sms", p.to_string()));
    }
    if let Some(s) = sub
        .slack_incoming_webhook_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(("slack", s.to_string()));
    }
    if let Some(t) = sub
        .microsoft_teams_incoming_webhook_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(("microsoft-teams", t.to_string()));
    }
    if let Some(w) = sub
        .subscriber_webhook
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(("webhook", w.to_string()));
    }
    None
}

pub(super) fn build_unsubscribe_url(base_url: &str, subscriber_id: &str, token: &str) -> String {
    format!(
        "{}/unsubscribe/{}-{}",
        base_url.trim_end_matches('/'),
        subscriber_id,
        token
    )
}

pub(super) fn build_manage_url(base_url: &str, subscriber_id: &str, token: &str) -> String {
    format!(
        "{}/update-subscription/{}-{}",
        base_url.trim_end_matches('/'),
        subscriber_id,
        token
    )
}

pub(super) fn build_confirm_url(base_url: &str, subscriber_id: &str, code: &str) -> String {
    format!(
        "{}/confirm-subscription/{}?verification-token={}",
        base_url.trim_end_matches('/'),
        subscriber_id,
        code
    )
}

pub(super) fn no_store_json(status: StatusCode, payload: &Value) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    (status, headers, payload.to_string()).into_response()
}

pub(super) struct SubscriberHookEvent<'a> {
    pub(super) workflow_trigger: &'a str,
    pub(super) realtime_event_type: &'a str,
    pub(super) subscriber_id: &'a str,
    pub(super) project_id: &'a str,
    pub(super) status_page_id: &'a str,
    pub(super) fields: Map<String, Value>,
    /// The subscription as it was, for an update; `None` for a new one.
    pub(super) before: Option<&'a StatusPageSubscriberFull>,
    /// The subscription as it is.
    pub(super) after: &'a StatusPageSubscriberFull,
}

/// What the audit log tells of a subscription: what the subscriber chose, and the page's resources
/// it is for by their IDs.
fn subscription_told(sub: &StatusPageSubscriberFull) -> PgRow {
    PgRow::from_iter(
        [
            ("isSubscriptionConfirmed", json!(sub.record.is_confirmed)),
            ("isUnsubscribed", json!(sub.record.is_unsubscribed)),
            (
                "isSubscribedToAllResources",
                json!(sub.is_subscribed_to_all_resources),
            ),
            (
                "statusPageResources",
                json!(sub.record.subscribed_resource_ids),
            ),
            (
                "isSubscribedToAllEventTypes",
                json!(sub.is_subscribed_to_all_event_types),
            ),
            ("statusPageEventTypes", json!(sub.status_page_event_types)),
            ("language", json!(sub.language)),
        ]
        .map(|(column, value)| (column.to_string(), value)),
    )
}

/// Tells the project's audit log what a subscriber changed of their subscription. No person of the
/// project made the change: it is an event of the system.
async fn tell_subscription_changed(
    state: &PlatformDomainState,
    before: &StatusPageSubscriberFull,
    after: &StatusPageSubscriberFull,
) {
    let (Some(service), Some(table), Ok(id)) = (
        state.hooked_service.as_ref(),
        find_table("StatusPageSubscriber"),
        Uuid::parse_str(&after.record.id),
    ) else {
        return;
    };
    let project = Uuid::parse_str(&after.record.project_id).ok();
    let was = Some(subscription_told(before));
    let change = RecordChange::new(id, project, was, subscription_told(after));
    service
        .record_update_in_audit_log(table, change, &InteractionProps::root())
        .await;
}

/// Tells the project's audit log of a visitor's new subscription, and of the page's resources it
/// is for, which its row does not hold. An event of the system, as a change of it is.
async fn tell_subscription_made(state: &PlatformDomainState, made: &StatusPageSubscriberFull) {
    let Some(audit) = &state.audit_emitter else {
        return;
    };
    let ids = made.record.subscribed_resource_ids.iter();
    let picked: BTreeSet<Uuid> = ids.filter_map(|id| Uuid::parse_str(id).ok()).collect();
    let mut lists = Map::new();
    if !picked.is_empty() {
        let records = picked.iter().map(|id| json!({ "_id": id }));
        lists.insert("statusPageResources".to_string(), records.collect());
    }
    let event = AuditEvent::made_by(
        &InteractionProps::root(),
        "StatusPageSubscriber",
        "create",
        &made.record.id,
        Some(made.record.project_id.clone()),
    );
    audit.record_create(event, lists).await;
}

/// Emits audit, workflow trigger, and realtime events for a subscriber write.
pub(super) async fn emit_subscriber_hooks(
    state: &PlatformDomainState,
    event: SubscriberHookEvent<'_>,
) {
    match event.before {
        Some(before) => tell_subscription_changed(state, before, event.after).await,
        None => tell_subscription_made(state, event.after).await,
    }
    if let Some(ref wf) = state.workflow_emitter {
        let mut data = event.fields;
        data.insert("_id".to_string(), json!(event.subscriber_id));
        // An update names only what it changed.
        if event.workflow_trigger != "on-update" {
            data.insert("statusPageId".to_string(), json!(event.status_page_id));
        }
        wf.emit_workflow(WorkflowTriggerEvent {
            table_name: "StatusPageSubscriber".to_string(),
            trigger: event.workflow_trigger.to_string(),
            record_id: event.subscriber_id.to_string(),
            tenant_id: Some(event.project_id.to_string()),
            data,
            is_part_of_create: false,
            heard_only_where_watched: false,
            updated_custom_fields: None,
        })
        .await;
    }
    if let Some(ref rt) = state.realtime_emitter {
        rt.emit_realtime(RealtimeEvent {
            table_name: "StatusPageSubscriber".to_string(),
            event_type: event.realtime_event_type.to_string(),
            record_id: event.subscriber_id.to_string(),
            tenant_id: Some(event.project_id.to_string()),
        })
        .await;
    }
}

/// Unwraps OneUptime's `{ "data": { ... } }` request envelope used by
/// `StatusPageAPI` clients, falling back to the top-level object for flat callers.
pub(crate) fn unwrap_data_envelope(body: &Value) -> &Value {
    body.get("data").filter(|v| v.is_object()).unwrap_or(body)
}

/// Reads an optional non-empty string field, unwrapping OneUptime typed JSON
/// objects such as `{ "_type": "Email", "value": "user@example.com" }`.
pub(super) fn read_opt_str(body: &Value, key: &str) -> Option<String> {
    let raw = body.get(key)?;
    let s = raw.as_str().or_else(|| {
        raw.as_object()
            .and_then(|obj| obj.get("value"))
            .and_then(Value::as_str)
    })?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Resolves an absolute status page base URL (`https://{customDomain}` or
/// `{http_protocol}://{host}/status-page/{statusPageId}`).
pub(super) fn resolve_status_page_base_url(
    state: &PlatformDomainState,
    policy: &StatusPageSubscriberPolicy,
    status_page_id: &str,
) -> String {
    let raw = policy.status_page_url.trim().trim_end_matches('/');
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return raw.to_string();
    }
    let scheme = state
        .config
        .http_protocol
        .trim()
        .trim_end_matches("://")
        .trim_end_matches(':');
    let scheme = if scheme.is_empty() { "https" } else { scheme };
    let host = state.config.host.trim().trim_end_matches('/');
    let host = if host.is_empty() {
        "oneuptime.com"
    } else {
        host
    };
    if raw.starts_with('/') {
        format!("{scheme}://{host}{raw}")
    } else {
        format!("{scheme}://{host}/status-page/{status_page_id}")
    }
}

/// Resolves an absolute logo URL for status page subscriber emails.
pub(super) fn resolve_status_page_logo_url(
    state: &PlatformDomainState,
    policy: &StatusPageSubscriberPolicy,
) -> Option<String> {
    let raw = policy.logo_url.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return Some(raw.to_string());
    }
    let scheme = state
        .config
        .http_protocol
        .trim()
        .trim_end_matches("://")
        .trim_end_matches(':');
    let scheme = if scheme.is_empty() { "https" } else { scheme };
    let host = state.config.host.trim().trim_end_matches('/');
    let host = if host.is_empty() {
        "oneuptime.com"
    } else {
        host
    };
    if raw.starts_with('/') {
        Some(format!("{scheme}://{host}{raw}"))
    } else {
        Some(format!("{scheme}://{host}/{raw}"))
    }
}

/// Enforces Node's `PublicMessageRateLimit` per-IP (including IPv6 `/64` and the
/// shared per-IP text-message budget) and per-contact limits on subscriber endpoints
/// using `ou_security::count_client_request` under Node's `pubmsg:rl:` keys.
///
/// Refusals and store unavailability are counted automatically in
/// `oneuptime.rate_limit.rejected.count` and `.unavailable.count` by
/// `count_client_request`. Text-message requests fail closed with HTTP 503 when
/// the rate-limit store is unreachable; other channels fail open.
pub(super) async fn enforce_subscriber_rate_limit(
    state: &PlatformDomainState,
    kind: SubscriberMessageKind,
    client_ip: Option<&str>,
    contact: &SubscriberRateLimitContact,
) -> Result<SubscriberRateLimitPermit, PlatformError> {
    let limits = state.config.subscriber_message_limits;
    let (per_client, per_contact) = limits.of(kind);
    let kind_str = kind.as_str();
    let client = client_ip
        .map(|ip| sanitize_key_segment(ip, false))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let now_ms = state.rate_limit_store.now_ms();
    let client_window_index = window_index_for(now_ms, limits.client_window_secs);
    let client_ttl = limits
        .client_window_secs
        .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
    let sends_text_message = contact.channel == SubscriberRateLimitChannel::TextMessage;

    // Text-message per-IP counter first, matching Node (`PublicMessageRateLimit.consume`):
    // when both counters are over, the tighter, more specific one is what the caller is told.
    let mut client_counters = Vec::with_capacity(2);
    if sends_text_message {
        client_counters.push(ClientCounterSpec {
            scope: SubscriberRateLimitScope::ClientTextMessages,
            limit: limits.text_messages_per_ip,
            ipv6_network_limit: None,
            key_prefix: "pubmsg:rl:text:c:".to_string(),
            window_index: client_window_index,
        });
    }
    client_counters.push(ClientCounterSpec {
        scope: SubscriberRateLimitScope::Client,
        limit: per_client,
        ipv6_network_limit: None,
        key_prefix: format!("pubmsg:rl:{kind_str}:c:"),
        window_index: client_window_index,
    });

    match count_client_request(
        &*state.rate_limit_store,
        &client,
        client_ttl,
        &[],
        &client_counters,
    )
    .await
    {
        Ok(Some(refusal)) => {
            if refusal.is_first_refusal_in_window {
                let limit = describe_subscriber_limit(&refusal, None);
                tracing::warn!(
                    "PublicMessageRateLimit: refused {kind_str} from {client} ({limit})"
                );
            }
            let message = match refusal.scope {
                SubscriberRateLimitScope::ClientTextMessages => kind.client_text_message_refusal(),
                SubscriberRateLimitScope::Client | SubscriberRateLimitScope::Contact => {
                    kind.client_refusal()
                }
            };
            return Err(PlatformError::TooManyRequests {
                message: message.to_string(),
                retry_after_secs: seconds_until_window_end(now_ms, limits.client_window_secs),
            });
        }
        Ok(None) => {}
        Err(error) => {
            if sends_text_message {
                tracing::error!(
                    %error,
                    "PublicMessageRateLimit: rate limit counter unavailable, refusing {kind_str} by text message"
                );
                return Err(PlatformError::ServiceUnavailable {
                    message: kind.text_message_unavailable_refusal().to_string(),
                    retry_after_secs: None,
                });
            }
            tracing::warn!(
                %error,
                "PublicMessageRateLimit: rate limit counter unavailable, sending {kind_str} uncounted"
            );
            return Ok(SubscriberRateLimitPermit::none());
        }
    }

    let contact_window_index = window_index_for(now_ms, limits.contact_window_secs);
    let contact_ttl = limits
        .contact_window_secs
        .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
    let contact_key = kind.count_of(contact, contact_window_index);
    let contact_spec = FixedCounterSpec {
        scope: SubscriberRateLimitScope::Contact,
        key: contact_key.clone(),
        limit: per_contact,
    };

    match count_client_request(
        &*state.rate_limit_store,
        &client,
        contact_ttl,
        std::slice::from_ref(&contact_spec),
        &[],
    )
    .await
    {
        Ok(Some(refusal)) => {
            if refusal.is_first_refusal_in_window {
                let limit = describe_subscriber_limit(&refusal, Some(contact.channel));
                tracing::warn!(
                    "PublicMessageRateLimit: refused {kind_str} from {client} ({limit})"
                );
            }
            Err(PlatformError::TooManyRequests {
                message: kind.contact_refusal(contact.channel),
                retry_after_secs: seconds_until_window_end(now_ms, limits.contact_window_secs),
            })
        }
        Ok(None) => Ok(SubscriberRateLimitPermit {
            contact_key: Some((contact_key, contact_ttl)),
        }),
        Err(error) => {
            if sends_text_message {
                tracing::error!(
                    %error,
                    "PublicMessageRateLimit: rate limit counter unavailable, refusing {kind_str} by text message"
                );
                return Err(PlatformError::ServiceUnavailable {
                    message: kind.text_message_unavailable_refusal().to_string(),
                    retry_after_secs: None,
                });
            }
            tracing::warn!(
                %error,
                "PublicMessageRateLimit: rate limit counter unavailable, sending {kind_str} uncounted"
            );
            Ok(SubscriberRateLimitPermit::none())
        }
    }
}

/// Refuses the resources that a visitor picks and the status page does not show them, all in one
/// answer and in the words the team gets. What their subscription `held` before it keeps: the page
/// sends every pick back with each change, and a resource may have left the page since.
pub(super) async fn check_resources_picked(
    state: &PlatformDomainState,
    status_page_id: &str,
    picked: &[String],
    held: &[String],
) -> Result<(), PlatformError> {
    let held: HashSet<String> = held.iter().map(|id| id.to_lowercase()).collect();
    let added: Vec<String> = picked
        .iter()
        .map(|id| js_trim(id).to_string())
        .filter(|id| !held.contains(&id.to_lowercase()))
        .collect();
    if added.is_empty() {
        return Ok(());
    }
    let shown = state
        .store
        .resources_shown_to_visitors(status_page_id, &added)
        .await?;
    let refused: Vec<&String> = added
        .iter()
        .filter(|id| !shown.contains(&id.to_lowercase()))
        .collect();
    if refused.is_empty() {
        return Ok(());
    }
    Err(PlatformError::BadData(refused_resources_message(refused)))
}

pub(super) fn read_resource_ids(body: &Value, key: &str) -> Vec<String> {
    body.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.as_str().map(ToString::to_string).or_else(|| {
                        item.get("_id")
                            .or_else(|| item.get("value"))
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                    })
                })
                .filter(|s| !s.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}
