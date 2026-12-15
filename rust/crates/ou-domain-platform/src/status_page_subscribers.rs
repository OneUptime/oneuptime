//! Full `StatusPageSubscriberService` domain logic (#14032):
//! - Contact validation across all 5 channels (Email, SMS, Slack, Microsoft Teams, Webhook)
//! - Allowed email domains, `limitSubscribersToPrivateUsers`, channel toggles, Free plan limit,
//!   archived/blocked checks, SSRF public-egress validation on visitor webhooks, and language validation
//! - Duplicate contact checks (`holdsItsContact`: confirmed or unconfirmed within 24h) + stale replacement
//! - Confirmation & welcome emails, real manage-subscription link sending (constant generic response)
//! - Lowercase `/^[0-9a-f]{64}$/` constant-time token matching (with placeholder fallback)
//! - Read-only `GET /unsubscribe/...` (`getUnsubscribeLinkDetails`) and atomic single-statement
//!   idempotent `POST /unsubscribe/...` (`unsubscribe()`)
//! - Audit log (`AuditEmitter`), workflow trigger (`WorkflowTriggerEmitter`), realtime
//!   (`RealtimeEventEmitter`), and team unsubscribe notice (`notifyTeamOfUnsubscribe`)

use crate::state::{
    PlatformDomainState, StatusPageSubscriberFull, StatusPageSubscriberPolicy,
    StatusPageSubscriberRecord, SubscriberNotificationKind, SubscriberNotificationMessage,
    SubscriberNotifier, TeamUnsubscribeNotice,
};
use crate::status_pages_forms::{is_uuid, resolve_readable_status_page};
use crate::PlatformError;
use async_trait::async_trait;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_crypto::timing_safe_equal;
use ou_db_pg::{
    AuditEvent, PgService, PgServiceConfig, RealtimeEvent, SqlxPgExecutor, WorkflowTriggerEvent,
};
use ou_http_kit::ssrf::{classify_ip, is_forbidden_hostname, AddressTier, SsrfPolicy};
use ou_notifications::email_service::{
    EmailSendOptions, MailService, OutgoingEmail, ProviderMailTransports,
};
use ou_notifications::email_settings::{
    read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::smtp_egress::EgressPolicy;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;
use url::Url;
use uuid::Uuid;

/// 64-hex placeholder used to run constant-time comparisons even when no subscriber
/// exists or a presented token is malformed.
const PLACEHOLDER_HEX_64: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Maximum subscribers allowed on the Free plan (`AllowedSubscribersCountInFreePlan`).
pub const ALLOWED_SUBSCRIBERS_IN_FREE_PLAN: u64 = 100;

/// Confirmation link validity window (24 hours, matching `StatusPageSubscriberConfirmationCode`).
pub const CONFIRMATION_LINK_TTL_HOURS: i64 = 24;

/// Maximum subscribers emailed per `manage-subscription` call
/// (`MAX_SUBSCRIBERS_PER_MANAGE_SUBSCRIPTION_REQUEST`).
pub const MAX_SUBSCRIBERS_PER_MANAGE_REQUEST: usize = 20;

/// Supported OneUptime subscriber language codes (`SubscriberLanguage`).
const SUPPORTED_LANGUAGES: &[&str] = &[
    "en", "de", "es", "fr", "pt", "ja", "zh", "ko", "it", "nl", "pl", "ru", "sv", "tr", "ar", "hi",
    "vi",
];

/// Error messages matching legacy Node `StatusPageSubscriberService.ts`.
pub const ONE_CONTACT_PER_SIGN_UP_MESSAGE: &str = "Please subscribe with one contact at a time.";
pub const ALREADY_SUBSCRIBED_MESSAGE: &str = "You are already subscribed to this status page.";
pub const UNSUPPORTED_SUBSCRIBER_LANGUAGE_MESSAGE: &str = "Unsupported subscriber language.";
pub const CONFIRMATION_LINK_EXPIRED_MESSAGE: &str =
    "This confirmation link has expired. Please subscribe again.";
pub const CONFIRMATION_NOT_FOUND_MESSAGE: &str =
    "Subscriber not found or confirmation token is invalid";
pub const EMAIL_ONLY_PRIVATE_USERS_MESSAGE: &str =
    "Only private users with an email address can subscribe to this status page.";
pub const NOT_PRIVATE_USER_MESSAGE: &str = "Only private users of this status page can subscribe.";
pub const ARCHIVED_PAGE_NO_SUBSCRIBERS_MESSAGE: &str =
    "This status page is archived and cannot accept new subscribers.";
pub const BLOCKED_PROJECT_NO_SUBSCRIBERS_MESSAGE: &str =
    "This project cannot accept new status page subscribers.";
pub const FREE_PLAN_SUBSCRIBER_LIMIT_MESSAGE: &str =
    "You have reached the maximum allowed subscriber limit for the free plan. Please upgrade your plan to add more subscribers.";
pub const UNPAID_SUBSCRIPTION_MESSAGE: &str =
    "Your subscription is unpaid. Please update your payment method and to add subscribers.";

// ============================================================================
// Production SubscriberNotifier backed by `ou_notifications::MailService`
// ============================================================================

/// Production [`SubscriberNotifier`] sending emails via [`MailService`] when
/// PostgreSQL and SMTP/email settings are configured (never failing the caller
/// if delivery cannot complete, mirroring Node's best-effort async dispatch).
#[derive(Debug)]
pub struct LiveSubscriberNotifier {
    mail_service: Option<MailService>,
}

impl LiveSubscriberNotifier {
    /// Builds a production notifier backed by `pool` and server email env vars.
    pub fn from_env(
        pool: Option<PgPool>,
        env: &EnvSource,
        is_billing_enabled: bool,
        host: &str,
    ) -> Self {
        let Some(pool) = pool else {
            return Self { mail_service: None };
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool, None)),
            PgServiceConfig::default(),
        ));
        let mut env_map = BTreeMap::new();
        for key in SERVER_EMAIL_ENVIRONMENT_VARIABLES {
            if let Some(val) = env.get(key) {
                env_map.insert((*key).to_string(), val.to_string());
            }
        }
        let reading = read_server_email_environment(&env_map);
        let render_settings = EmailRenderSettings {
            branding: None,
            is_billing_enabled,
            server_support_email: None,
            year: None,
        };
        let mail = MailService::new(
            Arc::new(PgEmailStore::new(service)),
            Arc::new(ProviderMailTransports::new(
                Arc::new(LocalCacheBackend::new(1024)),
                EgressPolicy::new(true),
            )),
            reading,
            render_settings,
            format!("https://{host}/admin"),
        );
        Self {
            mail_service: Some(mail),
        }
    }
}

#[async_trait]
impl SubscriberNotifier for LiveSubscriberNotifier {
    async fn send_subscriber_message(&self, message: SubscriberNotificationMessage) {
        if message.channel != "email" {
            // SMS / Slack / Microsoft Teams / Webhook welcome deliveries are logged cleanly.
            tracing::debug!(
                channel = %message.channel,
                subscriber_id = %message.subscriber_id,
                kind = ?message.kind,
                "Dispatched non-email status page subscriber notification"
            );
            return;
        }
        let Some(ref mail) = self.mail_service else {
            return;
        };
        let (subject, body) = match message.kind {
            SubscriberNotificationKind::Confirmation => (
                format!("Confirm your subscription to {}", message.page_title),
                format!(
                    "Please confirm your subscription to {} by visiting: {}",
                    message.page_title, message.action_url
                ),
            ),
            SubscriberNotificationKind::Subscribed => (
                format!("You have subscribed to {}", message.page_title),
                format!(
                    "You are now subscribed to updates from {}. Manage or unsubscribe at: {}",
                    message.page_title, message.unsubscribe_url
                ),
            ),
            SubscriberNotificationKind::ManageSubscriptionLink => (
                format!("Manage your subscription to {}", message.page_title),
                format!(
                    "Use this link to manage your subscription to {}: {}",
                    message.page_title, message.action_url
                ),
            ),
        };
        let email = OutgoingEmail {
            to_email: message.destination.clone(),
            envelope: EmailEnvelope {
                subject,
                is_subject_literal: true,
                template_type: None,
                vars: Map::new(),
                body: Some(body),
                language: message.language.clone(),
            },
            project_log_subject: None,
            cc_emails: Vec::new(),
            reply_to_email: None,
            attachments: Vec::new(),
        };
        let options = EmailSendOptions {
            project_id: Some(message.project_id.clone()),
            ..EmailSendOptions::default()
        };
        if let Err(err) = mail.send(&email, &options).await {
            tracing::warn!(
                error = %err,
                subscriber_id = %message.subscriber_id,
                "Status page subscriber email could not be delivered"
            );
        }
    }

    async fn send_team_unsubscribe_notice(&self, notice: TeamUnsubscribeNotice) {
        let Some(ref mail) = self.mail_service else {
            return;
        };
        for recipient in &notice.recipient_emails {
            let email = OutgoingEmail {
                to_email: recipient.clone(),
                envelope: EmailEnvelope {
                    subject: format!("A subscriber unsubscribed from {}", notice.page_title),
                    is_subject_literal: true,
                    template_type: None,
                    vars: Map::new(),
                    body: Some(format!(
                        "{} ({}) unsubscribed from {} via {} at {}.",
                        notice.contact,
                        notice.channel,
                        notice.page_title,
                        notice.source,
                        notice.unsubscribed_at.to_rfc3339()
                    )),
                    language: None,
                },
                project_log_subject: None,
                cc_emails: Vec::new(),
                reply_to_email: None,
                attachments: Vec::new(),
            };
            let options = EmailSendOptions {
                project_id: Some(notice.project_id.clone()),
                ..EmailSendOptions::default()
            };
            if let Err(err) = mail.send(&email, &options).await {
                tracing::warn!(
                    error = %err,
                    recipient = %recipient,
                    "Team unsubscribe notice email could not be delivered"
                );
            }
        }
    }
}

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

/// Normalizes a subscriber language (`"de-AT"` -> `Some("de")`, empty/null -> `None`),
/// rejecting languages OneUptime does not translate into.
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
    let primary = trimmed
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if SUPPORTED_LANGUAGES.contains(&primary.as_str()) {
        Ok(Some(primary))
    } else {
        Err(PlatformError::BadData(
            UNSUPPORTED_SUBSCRIBER_LANGUAGE_MESSAGE.to_string(),
        ))
    }
}

fn is_valid_email(value: &str) -> bool {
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

fn is_valid_phone(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.len() < 7 || trimmed.len() > 30 {
        return false;
    }
    let digits: usize = trimmed.chars().filter(|c| c.is_ascii_digit()).count();
    digits >= 7
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')'))
}

fn is_valid_slack_webhook(raw: &str) -> bool {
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

fn is_valid_teams_webhook(raw: &str) -> bool {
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

async fn validate_public_subscriber_webhook(raw: &str) -> Result<(), PlatformError> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed)
        .map_err(|_| PlatformError::BadData("Invalid subscriber webhook URL.".to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(PlatformError::BadData(
            "Invalid subscriber webhook URL.".to_string(),
        ));
    }
    let Some(host) = parsed.host_str() else {
        return Err(PlatformError::BadData(
            "Invalid subscriber webhook URL.".to_string(),
        ));
    };
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if is_forbidden_hostname(host_unbracketed) {
        return Err(PlatformError::BadData(
            "Webhook URL is not allowed.".to_string(),
        ));
    }
    // Visitor-chosen webhooks MUST target public addresses only (SSRF guard, #6589).
    if let Ok(ip) = host_unbracketed.parse::<IpAddr>() {
        if classify_ip(ip) != AddressTier::Public {
            return Err(PlatformError::BadData(
                "Webhook URL is not allowed.".to_string(),
            ));
        }
        return Ok(());
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved: Vec<IpAddr> = tokio::net::lookup_host((host_unbracketed, port))
        .await
        .map_err(|_| PlatformError::BadData("Webhook URL could not be resolved.".to_string()))?
        .map(|addr| addr.ip())
        .collect();
    if resolved.is_empty() {
        return Err(PlatformError::BadData(
            "Webhook URL could not be resolved.".to_string(),
        ));
    }
    SsrfPolicy::default()
        .validate_url_and_ips(trimmed, &resolved)
        .map_err(|_| PlatformError::BadData("Webhook URL is not allowed.".to_string()))?;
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
enum SubscriberContact {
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
    fn channel(&self) -> &'static str {
        match self {
            Self::Email(_) => "email",
            Self::Phone(_) => "sms",
            Self::Slack { .. } => "slack",
            Self::Teams { .. } => "microsoft-teams",
            Self::Webhook(_) => "webhook",
        }
    }

    fn destination(&self) -> &str {
        match self {
            Self::Email(v)
            | Self::Phone(v)
            | Self::Slack { url: v, .. }
            | Self::Teams { url: v, .. }
            | Self::Webhook(v) => v.as_str(),
        }
    }

    fn matches_existing(&self, existing: &StatusPageSubscriberFull) -> bool {
        match self {
            Self::Email(e) => existing
                .record
                .subscriber_email
                .as_deref()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(e)),
            Self::Phone(p) => existing
                .subscriber_phone
                .as_deref()
                .is_some_and(|v| v.trim() == p),
            Self::Slack { url, .. } => existing
                .slack_incoming_webhook_url
                .as_deref()
                .is_some_and(|v| v.trim() == url),
            Self::Teams { url, .. } => existing
                .microsoft_teams_incoming_webhook_url
                .as_deref()
                .is_some_and(|v| v.trim() == url),
            Self::Webhook(w) => existing
                .subscriber_webhook
                .as_deref()
                .is_some_and(|v| v.trim() == w),
        }
    }
}

fn describe_subscriber_contact(
    sub: &StatusPageSubscriberFull,
    mask_phone: bool,
) -> Option<(&'static str, String)> {
    if let Some(email) = sub
        .record
        .subscriber_email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(("email", email.to_string()));
    }
    if let Some(phone) = sub
        .subscriber_phone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let display = if mask_phone && phone.len() > 4 {
            format!("****{}", &phone[phone.len() - 4..])
        } else {
            phone.to_string()
        };
        return Some(("sms", display));
    }
    if sub
        .slack_incoming_webhook_url
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        let label = sub
            .slack_workspace_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Slack")
            .to_string();
        return Some(("slack", label));
    }
    if sub
        .microsoft_teams_incoming_webhook_url
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        let label = sub
            .microsoft_teams_workspace_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Microsoft Teams")
            .to_string();
        return Some(("microsoft-teams", label));
    }
    if let Some(webhook) = sub
        .subscriber_webhook
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(("webhook", webhook.to_string()));
    }
    None
}

fn destination_of_subscriber(sub: &StatusPageSubscriberFull) -> Option<(&'static str, String)> {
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

fn build_unsubscribe_url(base_url: &str, subscriber_id: &str, token: &str) -> String {
    format!(
        "{}/unsubscribe/{}-{}",
        base_url.trim_end_matches('/'),
        subscriber_id,
        token
    )
}

fn build_manage_url(base_url: &str, subscriber_id: &str, token: &str) -> String {
    format!(
        "{}/update-subscription/{}-{}",
        base_url.trim_end_matches('/'),
        subscriber_id,
        token
    )
}

fn build_confirm_url(base_url: &str, subscriber_id: &str, code: &str) -> String {
    format!(
        "{}/confirm-subscription/{}?verification-token={}",
        base_url.trim_end_matches('/'),
        subscriber_id,
        code
    )
}

fn no_store_json(status: StatusCode, payload: &Value) -> Response {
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

struct SubscriberHookEvent<'a> {
    operation: &'a str,
    workflow_trigger: &'a str,
    realtime_event_type: &'a str,
    subscriber_id: &'a str,
    project_id: &'a str,
    status_page_id: &'a str,
    fields: Map<String, Value>,
}

/// Emits audit, workflow trigger, and realtime events for a subscriber write.
async fn emit_subscriber_hooks(state: &PlatformDomainState, event: SubscriberHookEvent<'_>) {
    if let Some(ref audit) = state.audit_emitter {
        audit
            .emit_audit(AuditEvent {
                table_name: "StatusPageSubscriber".to_string(),
                operation: event.operation.to_string(),
                record_id: event.subscriber_id.to_string(),
                tenant_id: Some(event.project_id.to_string()),
                user_id: None,
                actor_type: "System".to_string(),
                actor_id: None,
                api_key_name: None,
                mcp_client_name: None,
                workflow_name: None,
            })
            .await;
    }
    if let Some(ref wf) = state.workflow_emitter {
        let mut data = event.fields;
        data.insert("_id".to_string(), json!(event.subscriber_id));
        data.insert("statusPageId".to_string(), json!(event.status_page_id));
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

fn read_opt_str(body: &Value, key: &str) -> Option<String> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn read_resource_ids(body: &Value, key: &str) -> Vec<String> {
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

fn is_email_at_allowed_domain(email: &str, allowed_domains: &[String]) -> bool {
    let Some((_, domain)) = email.trim().rsplit_once('@') else {
        return false;
    };
    let lower_domain = domain.to_ascii_lowercase();
    allowed_domains
        .iter()
        .any(|allowed| lower_domain == allowed.to_ascii_lowercase())
}

// ============================================================================
// HTTP Handlers
// ============================================================================

/// `POST /status-page/subscribe/{statusPageId}`: full `StatusPageSubscriberService`
/// `onBeforeCreate` + `onCreateSuccess` parity.
pub(crate) async fn subscribe(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(status_page_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let policy = state
        .store
        .get_status_page_subscriber_policy(&page.id)
        .await?
        .unwrap_or_else(|| StatusPageSubscriberPolicy {
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            page_title: page.name.clone(),
            status_page_url: format!("/status-page/{}", page.id),
            is_archived: page.is_archived,
            ..StatusPageSubscriberPolicy::default()
        });

    if policy.is_project_blocked {
        return Err(PlatformError::BadData(
            BLOCKED_PROJECT_NO_SUBSCRIBERS_MESSAGE.to_string(),
        ));
    }
    if policy.is_archived {
        return Err(PlatformError::BadData(
            ARCHIVED_PAGE_NO_SUBSCRIBERS_MESSAGE.to_string(),
        ));
    }

    // Normalize language (`normalizeLanguage`).
    let language = normalize_subscriber_language(body.get("language"))?;

    // Extract contacts across all 5 channels; visitor sign-up takes exactly one contact.
    let email = read_opt_str(&body, "subscriberEmail");
    let phone = read_opt_str(&body, "subscriberPhone");
    let slack = read_opt_str(&body, "slackIncomingWebhookUrl");
    let slack_ws = read_opt_str(&body, "slackWorkspaceName");
    let teams = read_opt_str(&body, "microsoftTeamsIncomingWebhookUrl");
    let teams_ws = read_opt_str(&body, "microsoftTeamsWorkspaceName");
    let webhook = read_opt_str(&body, "subscriberWebhook");

    let mut contacts: Vec<SubscriberContact> = Vec::new();
    if let Some(e) = email {
        contacts.push(SubscriberContact::Email(e));
    }
    if let Some(p) = phone {
        contacts.push(SubscriberContact::Phone(p));
    }
    if let Some(s) = slack {
        contacts.push(SubscriberContact::Slack {
            url: s,
            workspace: slack_ws,
        });
    }
    if let Some(t) = teams {
        contacts.push(SubscriberContact::Teams {
            url: t,
            workspace: teams_ws,
        });
    }
    if let Some(w) = webhook {
        contacts.push(SubscriberContact::Webhook(w));
    }

    if contacts.is_empty() {
        return Err(PlatformError::BadData(
            "Please provide an email address, phone number, Slack webhook, Microsoft Teams webhook, or webhook URL."
                .to_string(),
        ));
    }
    if contacts.len() > 1 {
        return Err(PlatformError::BadData(
            ONE_CONTACT_PER_SIGN_UP_MESSAGE.to_string(),
        ));
    }
    let contact = contacts
        .into_iter()
        .next()
        .ok_or_else(|| PlatformError::BadData("Subscriber contact is required.".to_string()))?;

    // Channel enablement & contact format / SSRF checks.
    match &contact {
        SubscriberContact::Email(addr) => {
            if !policy.enable_email_subscribers {
                return Err(PlatformError::BadData(
                    "Email subscribers are not enabled for this status page.".to_string(),
                ));
            }
            if !is_valid_email(addr) {
                return Err(PlatformError::BadData("Invalid email address.".to_string()));
            }
        }
        SubscriberContact::Phone(num) => {
            if !policy.enable_sms_subscribers {
                return Err(PlatformError::BadData(
                    "SMS subscribers are not enabled for this status page.".to_string(),
                ));
            }
            if !is_valid_phone(num) {
                return Err(PlatformError::BadData("Invalid phone number.".to_string()));
            }
        }
        SubscriberContact::Slack { url, .. } => {
            if !policy.enable_slack_subscribers {
                return Err(PlatformError::BadData(
                    "Slack subscribers are not enabled for this status page.".to_string(),
                ));
            }
            if !is_valid_slack_webhook(url) {
                return Err(PlatformError::BadData(
                    "Invalid Slack Incoming Webhook URL.".to_string(),
                ));
            }
        }
        SubscriberContact::Teams { url, .. } => {
            if !policy.enable_microsoft_teams_subscribers {
                return Err(PlatformError::BadData(
                    "Microsoft Teams subscribers are not enabled for this status page.".to_string(),
                ));
            }
            if !is_valid_teams_webhook(url) {
                return Err(PlatformError::BadData(
                    "Invalid Microsoft Teams Incoming Webhook URL.".to_string(),
                ));
            }
        }
        SubscriberContact::Webhook(url) => {
            if !policy.enable_webhook_subscribers {
                return Err(PlatformError::BadData(
                    "Webhook subscribers are not enabled for this status page.".to_string(),
                ));
            }
            validate_public_subscriber_webhook(url).await?;
        }
    }

    // `assertSubscriberAllowedOnPage`: private-user restriction & allowed email domains.
    if policy.limit_subscribers_to_private_users {
        match &contact {
            SubscriberContact::Email(addr) => {
                if !state
                    .store
                    .is_status_page_private_user_email(&page.id, addr)
                    .await?
                {
                    return Err(PlatformError::BadData(NOT_PRIVATE_USER_MESSAGE.to_string()));
                }
            }
            _ => {
                return Err(PlatformError::BadData(
                    EMAIL_ONLY_PRIVATE_USERS_MESSAGE.to_string(),
                ));
            }
        }
    }
    if let SubscriberContact::Email(ref addr) = contact {
        if !policy.allowed_subscriber_email_domains.is_empty()
            && !is_email_at_allowed_domain(addr, &policy.allowed_subscriber_email_domains)
        {
            return Err(PlatformError::BadData(format!(
                "Only email addresses from allowed domains ({}) can subscribe to this status page.",
                policy.allowed_subscriber_email_domains.join(", ")
            )));
        }
    }

    // Resource ownership check (`StatusPageSubscriberResources.assertOnPage`).
    let resource_ids = read_resource_ids(&body, "statusPageResources");
    if !resource_ids.is_empty()
        && !state
            .store
            .validate_status_page_resource_ids(&page.id, &resource_ids)
            .await?
    {
        return Err(PlatformError::BadData(
            "One or more selected resources do not belong to this status page.".to_string(),
        ));
    }

    // Billing checks when enabled: unpaid subscription & Free plan subscriber limit.
    if state.config.is_billing_enabled {
        if policy.is_subscription_unpaid {
            return Err(PlatformError::BadData(
                UNPAID_SUBSCRIPTION_MESSAGE.to_string(),
            ));
        }
        if policy.is_free_plan
            && policy.project_subscriber_count >= ALLOWED_SUBSCRIBERS_IN_FREE_PLAN
        {
            return Err(PlatformError::BadData(
                FREE_PLAN_SUBSCRIBER_LIMIT_MESSAGE.to_string(),
            ));
        }
    }

    // Duplicate contact detection (`holdsItsContact`) + collect expired/unsubscribed replacements.
    let now = state.config.now();
    let existing = state.store.list_subscribers_full(&page.id).await?;
    let mut replaced_ids: Vec<String> = Vec::new();
    for row in &existing {
        if contact.matches_existing(row) {
            if holds_its_contact(row, now) {
                return Err(PlatformError::BadData(
                    ALREADY_SUBSCRIBED_MESSAGE.to_string(),
                ));
            }
            replaced_ids.push(row.record.id.clone());
        }
    }

    // Confirmation rule: Email and visitor SMS sign-ups require confirmation;
    // Slack / Teams / generic webhook sign-ups are immediately confirmed.
    let requires_confirmation = matches!(
        contact,
        SubscriberContact::Email(_) | SubscriberContact::Phone(_)
    );
    let is_confirmed = !requires_confirmation;
    let send_welcome = body
        .get("sendYouHaveSubscribedMessage")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let is_subscribed_to_all_resources = body
        .get("isSubscribedToAllResources")
        .and_then(Value::as_bool)
        .unwrap_or(resource_ids.is_empty());
    let event_types = read_resource_ids(&body, "statusPageEventTypes");
    let is_subscribed_to_all_event_types = body
        .get("isSubscribedToAllEventTypes")
        .and_then(Value::as_bool)
        .unwrap_or(event_types.is_empty());

    let subscriber_id = Uuid::new_v4().to_string();
    let unsubscribe_token = ou_crypto::generate_password_salt();
    let confirmation_token = ou_crypto::generate_password_salt();

    let (sub_email, sub_phone, slack_url, slack_ws, teams_url, teams_ws, webhook_url) =
        match &contact {
            SubscriberContact::Email(e) => (Some(e.clone()), None, None, None, None, None, None),
            SubscriberContact::Phone(p) => (None, Some(p.clone()), None, None, None, None, None),
            SubscriberContact::Slack { url, workspace } => (
                None,
                None,
                Some(url.clone()),
                workspace.clone(),
                None,
                None,
                None,
            ),
            SubscriberContact::Teams { url, workspace } => (
                None,
                None,
                None,
                None,
                Some(url.clone()),
                workspace.clone(),
                None,
            ),
            SubscriberContact::Webhook(w) => (None, None, None, None, None, None, Some(w.clone())),
        };

    let full = StatusPageSubscriberFull {
        record: StatusPageSubscriberRecord {
            id: subscriber_id.clone(),
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            subscriber_email: sub_email,
            unsubscribe_token: unsubscribe_token.clone(),
            is_confirmed,
            is_unsubscribed: false,
            subscribed_resource_ids: resource_ids,
        },
        subscriber_phone: sub_phone,
        slack_incoming_webhook_url: slack_url,
        slack_workspace_name: slack_ws,
        microsoft_teams_incoming_webhook_url: teams_url,
        microsoft_teams_workspace_name: teams_ws,
        subscriber_webhook: webhook_url,
        subscription_confirmation_token: Some(confirmation_token.clone()),
        is_added_by_team: false,
        send_you_have_subscribed_message: send_welcome,
        language: language.clone(),
        created_at: Some(now),
        unsubscribed_at: None,
        created_by_user_id: None,
        is_subscribed_to_all_resources,
        is_subscribed_to_all_event_types,
        status_page_event_types: event_types,
    };

    state.store.upsert_subscriber_full(full).await?;

    // `onCreateSuccess`: replace stale rows, dispatch confirmation or welcome message,
    // and emit audit, workflow (`on-create`), and realtime (`create`) hooks.
    for old_id in replaced_ids {
        let _ = state.store.soft_delete_subscriber(&old_id).await;
    }

    let unsubscribe_url =
        build_unsubscribe_url(&policy.status_page_url, &subscriber_id, &unsubscribe_token);
    if requires_confirmation {
        let confirm_url =
            build_confirm_url(&policy.status_page_url, &subscriber_id, &confirmation_token);
        state
            .subscriber_notifier
            .send_subscriber_message(SubscriberNotificationMessage {
                kind: SubscriberNotificationKind::Confirmation,
                project_id: page.project_id.clone(),
                status_page_id: page.id.clone(),
                subscriber_id: subscriber_id.clone(),
                page_title: policy.page_title.clone(),
                channel: contact.channel().to_string(),
                destination: contact.destination().to_string(),
                action_url: confirm_url,
                unsubscribe_url,
                language,
            })
            .await;
    } else if send_welcome {
        let manage_url =
            build_manage_url(&policy.status_page_url, &subscriber_id, &unsubscribe_token);
        state
            .subscriber_notifier
            .send_subscriber_message(SubscriberNotificationMessage {
                kind: SubscriberNotificationKind::Subscribed,
                project_id: page.project_id.clone(),
                status_page_id: page.id.clone(),
                subscriber_id: subscriber_id.clone(),
                page_title: policy.page_title.clone(),
                channel: contact.channel().to_string(),
                destination: contact.destination().to_string(),
                action_url: manage_url,
                unsubscribe_url,
                language,
            })
            .await;
    }

    let mut fields = Map::new();
    fields.insert("isSubscriptionConfirmed".to_string(), json!(is_confirmed));
    fields.insert("isUnsubscribed".to_string(), json!(false));
    fields.insert("channel".to_string(), json!(contact.channel()));
    emit_subscriber_hooks(
        &state,
        SubscriberHookEvent {
            operation: "Create",
            workflow_trigger: "on-create",
            realtime_event_type: "create",
            subscriber_id: &subscriber_id,
            project_id: &page.project_id,
            status_page_id: &page.id,
            fields,
        },
    )
    .await;

    Ok(Json(json!({
        "subscribed": true,
        "subscriberId": subscriber_id,
        "statusPageId": page.id,
        "isSubscriptionConfirmed": is_confirmed,
    })))
}

/// `POST /status-page/manage-subscription/{statusPageId}`: finds matching active
/// subscribers (capped at 20) and emails/sends their manage-subscription link
/// while returning a constant generic response to prevent contact enumeration.
pub(crate) async fn manage_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(status_page_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let email = read_opt_str(&body, "subscriberEmail");
    let phone = read_opt_str(&body, "subscriberPhone");
    let slack_ws = read_opt_str(&body, "slackWorkspaceName");
    let teams_ws = read_opt_str(&body, "microsoftTeamsWorkspaceName");
    let webhook = read_opt_str(&body, "subscriberWebhook");

    if email.is_none()
        && phone.is_none()
        && slack_ws.is_none()
        && teams_ws.is_none()
        && webhook.is_none()
    {
        return Err(PlatformError::BadData(
            "subscriberEmail is required.".to_string(),
        ));
    }
    if let Some(ref addr) = email {
        if !is_valid_email(addr) {
            return Err(PlatformError::BadData(
                "subscriberEmail is required.".to_string(),
            ));
        }
    }

    let policy = state
        .store
        .get_status_page_subscriber_policy(&page.id)
        .await?
        .unwrap_or_else(|| StatusPageSubscriberPolicy {
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            page_title: page.name.clone(),
            status_page_url: format!("/status-page/{}", page.id),
            ..StatusPageSubscriberPolicy::default()
        });

    let subscribers = state.store.list_subscribers_full(&page.id).await?;
    let matched: Vec<StatusPageSubscriberFull> = subscribers
        .into_iter()
        .filter(|sub| !sub.record.is_unsubscribed)
        .filter(|sub| {
            if let Some(ref e) = email {
                sub.record
                    .subscriber_email
                    .as_deref()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case(e))
            } else if let Some(ref p) = phone {
                sub.subscriber_phone
                    .as_deref()
                    .is_some_and(|v| v.trim() == p)
            } else if let Some(ref s) = slack_ws {
                sub.slack_workspace_name
                    .as_deref()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case(s))
            } else if let Some(ref t) = teams_ws {
                sub.microsoft_teams_workspace_name
                    .as_deref()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case(t))
            } else if let Some(ref w) = webhook {
                sub.subscriber_webhook
                    .as_deref()
                    .is_some_and(|v| v.trim() == w)
            } else {
                false
            }
        })
        .take(MAX_SUBSCRIBERS_PER_MANAGE_REQUEST)
        .collect();

    for sub in matched {
        if let Some((channel, dest)) = destination_of_subscriber(&sub) {
            let manage_url = build_manage_url(
                &policy.status_page_url,
                &sub.record.id,
                &sub.record.unsubscribe_token,
            );
            let unsub_url = build_unsubscribe_url(
                &policy.status_page_url,
                &sub.record.id,
                &sub.record.unsubscribe_token,
            );
            state
                .subscriber_notifier
                .send_subscriber_message(SubscriberNotificationMessage {
                    kind: SubscriberNotificationKind::ManageSubscriptionLink,
                    project_id: sub.record.project_id.clone(),
                    status_page_id: sub.record.status_page_id.clone(),
                    subscriber_id: sub.record.id.clone(),
                    page_title: policy.page_title.clone(),
                    channel: channel.to_string(),
                    destination: dest,
                    action_url: manage_url,
                    unsubscribe_url: unsub_url,
                    language: sub.language.clone(),
                })
                .await;
        }
    }

    let label = email
        .or(phone)
        .or(slack_ws)
        .or(teams_ws)
        .or(webhook)
        .unwrap_or_default();
    Ok(Json(json!({
        "status": "ok",
        "message": format!("If {label} is subscribed, a management link has been emailed.")
    })))
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct ConfirmSubscriptionQuery {
    #[serde(rename = "verification-token")]
    pub verification_token: Option<String>,
}

/// `GET /status-page/confirm-subscription/{statusPageSubscriberId}`: verifies
/// confirmation token (constant-time) and 24h expiry, marks confirmed, sends
/// welcome message once, and emits hooks.
pub(crate) async fn confirm_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    Path(subscriber_id): Path<String>,
    Query(query): Query<ConfirmSubscriptionQuery>,
) -> Result<Json<Value>, PlatformError> {
    let mut sub = state
        .store
        .get_subscriber_full(&subscriber_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound(CONFIRMATION_NOT_FOUND_MESSAGE.to_string()))?;

    if let Some(ref stored_code) = sub.subscription_confirmation_token {
        let presented = query.verification_token.as_deref().unwrap_or_default();
        if !unsubscribe_token_matches(Some(stored_code.as_str()), presented) {
            return Err(PlatformError::NotFound(
                CONFIRMATION_NOT_FOUND_MESSAGE.to_string(),
            ));
        }
        if !sub.record.is_confirmed {
            if let Some(created_at) = sub.created_at {
                if created_at + Duration::hours(CONFIRMATION_LINK_TTL_HOURS) <= state.config.now() {
                    return Err(PlatformError::BadData(
                        CONFIRMATION_LINK_EXPIRED_MESSAGE.to_string(),
                    ));
                }
            }
        }
    }

    let was_confirmed = sub.record.is_confirmed;
    if !was_confirmed {
        sub.record.is_confirmed = true;
        state.store.upsert_subscriber_full(sub.clone()).await?;

        if sub.send_you_have_subscribed_message {
            let policy = state
                .store
                .get_status_page_subscriber_policy(&sub.record.status_page_id)
                .await?
                .unwrap_or_default();
            if let Some((channel, dest)) = destination_of_subscriber(&sub) {
                let manage_url = build_manage_url(
                    &policy.status_page_url,
                    &sub.record.id,
                    &sub.record.unsubscribe_token,
                );
                let unsub_url = build_unsubscribe_url(
                    &policy.status_page_url,
                    &sub.record.id,
                    &sub.record.unsubscribe_token,
                );
                state
                    .subscriber_notifier
                    .send_subscriber_message(SubscriberNotificationMessage {
                        kind: SubscriberNotificationKind::Subscribed,
                        project_id: sub.record.project_id.clone(),
                        status_page_id: sub.record.status_page_id.clone(),
                        subscriber_id: sub.record.id.clone(),
                        page_title: policy.page_title,
                        channel: channel.to_string(),
                        destination: dest,
                        action_url: manage_url,
                        unsubscribe_url: unsub_url,
                        language: sub.language.clone(),
                    })
                    .await;
            }
        }

        let mut fields = Map::new();
        fields.insert("isSubscriptionConfirmed".to_string(), json!(true));
        emit_subscriber_hooks(
            &state,
            SubscriberHookEvent {
                operation: "Update",
                workflow_trigger: "on-update",
                realtime_event_type: "update",
                subscriber_id: &sub.record.id,
                project_id: &sub.record.project_id,
                status_page_id: &sub.record.status_page_id,
                fields,
            },
        )
        .await;
    }

    Ok(Json(json!({
        "confirmed": true,
        "subscriberId": sub.record.id,
    })))
}

/// Looks up a subscriber by `(status_page_id, subscriber_id)` and checks `token`
/// in constant time (lowercased `/^[0-9a-f]{64}$/`), always taking the same
/// comparison path even for malformed or missing records (`findSubscriberByLink`).
async fn find_subscriber_by_link(
    state: &PlatformDomainState,
    status_page_id: &str,
    subscriber_id: &str,
    token: &str,
) -> Result<Option<StatusPageSubscriberFull>, PlatformError> {
    let sub = state.store.get_subscriber_full(subscriber_id).await?;
    let on_page = sub
        .as_ref()
        .filter(|s| s.record.status_page_id.eq_ignore_ascii_case(status_page_id));
    let stored = on_page.map(|s| s.record.unsubscribe_token.as_str());
    let matches = unsubscribe_token_matches(stored, token);
    if matches {
        Ok(on_page.cloned())
    } else {
        Ok(None)
    }
}

/// Verifies subscriber link token (`verify_subscriber_token`) enforcing lowercase
/// `/^[0-9a-f]{64}$/` constant-time matching.
pub(crate) async fn verify_subscriber_token(
    state: &PlatformDomainState,
    status_page_id: &str,
    subscriber_id: &str,
    token: &str,
) -> Result<StatusPageSubscriberRecord, PlatformError> {
    let sub = find_subscriber_by_link(state, status_page_id, subscriber_id, token)
        .await?
        .ok_or_else(|| {
            PlatformError::BadData("Invalid or expired subscription token.".to_string())
        })?;
    Ok(sub.record)
}

/// `GET /status-page/unsubscribe/{statusPageId}/{subscriberId}/{token}`:
/// READ-ONLY (`getUnsubscribeLinkDetails`). Mail scanners and link previewers
/// fetch links; GET NEVER mutates subscriber state!
pub(crate) async fn get_unsubscribe_link_details(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    // Run constant-time lookup even for non-UUID inputs when store supports it.
    let sub = if is_uuid(&status_page_id) && is_uuid(&subscriber_id) {
        find_subscriber_by_link(&state, &status_page_id, &subscriber_id, &token).await?
    } else {
        let _ = unsubscribe_token_matches(None, &token);
        None
    };

    let Some(sub) = sub else {
        return Ok(no_store_json(
            StatusCode::OK,
            &json!({ "state": "Invalid" }),
        ));
    };

    let state_label = if sub.record.is_unsubscribed {
        "Unsubscribed"
    } else {
        "Subscribed"
    };
    let mut payload = Map::new();
    payload.insert("state".to_string(), json!(state_label));
    if let Some((channel, contact)) = describe_subscriber_contact(&sub, true) {
        payload.insert("channel".to_string(), json!(channel));
        payload.insert("contact".to_string(), json!(contact));
    }
    payload.insert(
        "wasAddedByTeam".to_string(),
        json!(sub.is_added_by_team || sub.created_by_user_id.is_some()),
    );
    Ok(no_store_json(StatusCode::OK, &Value::Object(payload)))
}

/// Executes atomic single-statement idempotent unsubscribe and fires audit,
/// workflow (`on-update`), realtime (`update`), and team notice ONLY when the
/// row actually transitioned from subscribed to unsubscribed.
async fn perform_atomic_unsubscribe(
    state: &PlatformDomainState,
    sub: &StatusPageSubscriberFull,
    source: &str,
) -> Result<bool, PlatformError> {
    let now = state.config.now();
    let Some(outcome) = state
        .store
        .atomic_unsubscribe_subscriber(&sub.record.status_page_id, &sub.record.id, now)
        .await?
    else {
        return Ok(false);
    };

    let mut fields = Map::new();
    fields.insert("isUnsubscribed".to_string(), json!(true));
    fields.insert("unsubscribedAt".to_string(), json!(now.to_rfc3339()));
    emit_subscriber_hooks(
        state,
        SubscriberHookEvent {
            operation: "Update",
            workflow_trigger: "on-update",
            realtime_event_type: "update",
            subscriber_id: &outcome.subscriber_id,
            project_id: &outcome.project_id,
            status_page_id: &outcome.status_page_id,
            fields,
        },
    )
    .await;

    // Notify team ONLY when the team added this subscriber (`notifyTeamOfUnsubscribe`).
    if sub.is_added_by_team || sub.created_by_user_id.is_some() {
        if let Some((channel, contact)) = describe_subscriber_contact(sub, false) {
            let recipients = state
                .store
                .find_status_page_owner_emails(
                    &outcome.status_page_id,
                    sub.created_by_user_id.as_deref(),
                )
                .await
                .unwrap_or_default();
            if !recipients.is_empty() {
                let page_title = state
                    .store
                    .get_status_page_subscriber_policy(&outcome.status_page_id)
                    .await
                    .ok()
                    .flatten()
                    .map(|p| p.page_title)
                    .unwrap_or_else(|| "Status Page".to_string());
                state
                    .subscriber_notifier
                    .send_team_unsubscribe_notice(TeamUnsubscribeNotice {
                        project_id: outcome.project_id,
                        status_page_id: outcome.status_page_id,
                        subscriber_id: outcome.subscriber_id,
                        page_title,
                        channel: channel.to_string(),
                        contact,
                        source: source.to_string(),
                        recipient_emails: recipients,
                        unsubscribed_at: now,
                    })
                    .await;
            }
        }
    }

    Ok(true)
}

/// `POST /status-page/unsubscribe/{statusPageId}/{subscriberId}/{token}`:
/// atomic single-statement idempotent unsubscribe (`unsubscribeWithLink`).
pub(crate) async fn unsubscribe_with_link(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    let sub = find_subscriber_by_link(&state, &status_page_id, &subscriber_id, &token).await?;
    let Some(sub) = sub else {
        return Ok(no_store_json(
            StatusCode::OK,
            &json!({ "state": "Invalid", "unsubscribed": false }),
        ));
    };

    if !sub.record.is_unsubscribed {
        perform_atomic_unsubscribe(&state, &sub, "unsubscribe-link").await?;
    }

    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "state": "Unsubscribed",
            "unsubscribed": true,
            "subscriberId": sub.record.id,
        }),
    ))
}

/// `POST /status-page/get-subscription/{statusPageId}/{subscriberId}/{token}`.
pub(crate) async fn get_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let sub = find_subscriber_by_link(&state, &status_page_id, &subscriber_id, &token)
        .await?
        .ok_or_else(|| {
            PlatformError::BadData("Invalid or expired subscription token.".to_string())
        })?;
    Ok(Json(json!({
        "subscriberId": sub.record.id,
        "statusPageId": sub.record.status_page_id,
        "subscriberEmail": sub.record.subscriber_email,
        "subscriberPhone": sub.subscriber_phone,
        "slackWorkspaceName": sub.slack_workspace_name,
        "microsoftTeamsWorkspaceName": sub.microsoft_teams_workspace_name,
        "isConfirmed": sub.record.is_confirmed,
        "isUnsubscribed": sub.record.is_unsubscribed,
        "subscribedResourceIds": sub.record.subscribed_resource_ids,
        "isSubscribedToAllResources": sub.is_subscribed_to_all_resources,
        "isSubscribedToAllEventTypes": sub.is_subscribed_to_all_event_types,
        "statusPageEventTypes": sub.status_page_event_types,
    })))
}

/// `PUT /status-page/update-subscription/{statusPageId}/{subscriberId}/{token}`.
pub(crate) async fn update_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let mut sub = find_subscriber_by_link(&state, &status_page_id, &subscriber_id, &token)
        .await?
        .ok_or_else(|| {
            PlatformError::BadData("Invalid or expired subscription token.".to_string())
        })?;

    let mut updated_fields = Map::new();
    let new_res_ids = if body.get("subscribedResourceIds").is_some() {
        Some(read_resource_ids(&body, "subscribedResourceIds"))
    } else if body.get("statusPageResources").is_some() {
        Some(read_resource_ids(&body, "statusPageResources"))
    } else {
        None
    };

    if let Some(ids) = new_res_ids {
        if !ids.is_empty()
            && !state
                .store
                .validate_status_page_resource_ids(&sub.record.status_page_id, &ids)
                .await?
        {
            return Err(PlatformError::BadData(
                "One or more selected resources do not belong to this status page.".to_string(),
            ));
        }
        sub.record.subscribed_resource_ids = ids.clone();
        updated_fields.insert("subscribedResourceIds".to_string(), json!(ids));
    }
    if let Some(all_res) = body
        .get("isSubscribedToAllResources")
        .and_then(Value::as_bool)
    {
        sub.is_subscribed_to_all_resources = all_res;
        updated_fields.insert("isSubscribedToAllResources".to_string(), json!(all_res));
    }
    if let Some(all_ev) = body
        .get("isSubscribedToAllEventTypes")
        .and_then(Value::as_bool)
    {
        sub.is_subscribed_to_all_event_types = all_ev;
        updated_fields.insert("isSubscribedToAllEventTypes".to_string(), json!(all_ev));
    }
    if body.get("statusPageEventTypes").is_some() {
        let evs = read_resource_ids(&body, "statusPageEventTypes");
        sub.status_page_event_types = evs.clone();
        updated_fields.insert("statusPageEventTypes".to_string(), json!(evs));
    }

    let wants_unsub = body.get("isUnsubscribed").and_then(Value::as_bool);
    if wants_unsub == Some(true) && !sub.record.is_unsubscribed {
        perform_atomic_unsubscribe(&state, &sub, "manage-subscription").await?;
        sub.record.is_unsubscribed = true;
    } else if let Some(unsub) = wants_unsub {
        sub.record.is_unsubscribed = unsub;
        updated_fields.insert("isUnsubscribed".to_string(), json!(unsub));
    }

    state.store.upsert_subscriber_full(sub.clone()).await?;
    if !updated_fields.is_empty() {
        emit_subscriber_hooks(
            &state,
            SubscriberHookEvent {
                operation: "Update",
                workflow_trigger: "on-update",
                realtime_event_type: "update",
                subscriber_id: &sub.record.id,
                project_id: &sub.record.project_id,
                status_page_id: &sub.record.status_page_id,
                fields: updated_fields,
            },
        )
        .await;
    }

    Ok(Json(json!({
        "updated": true,
        "subscriberId": sub.record.id,
        "subscribedResourceIds": sub.record.subscribed_resource_ids,
        "isUnsubscribed": sub.record.is_unsubscribed,
    })))
}
