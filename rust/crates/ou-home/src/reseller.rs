//! Reseller inquiry form validation, bounded fixed-window rate limiter (IPv6 `/64`
//! bucketing), same-origin & JSON checks, honeypot trap, and email dispatch
//! (`packages/Home/Utils/ResellerInquiry.ts`, `FixedWindowRateLimiter.ts`, `API/ResellerInquiryAPI.ts`, `#13773`).

use crate::templates::encode_uri_component;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use ou_security::client_ip::RateLimitClient;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

pub const RESELLER_INQUIRY_PATH: &str = "/resellers/contact";
pub const DEFAULT_RESELLER_INQUIRY_INBOX: &str = "sales@oneuptime.com";
pub const RESELLER_INQUIRY_HONEYPOT_FIELD: &str = "contactPreference";

pub const PER_SENDER_LIMIT: usize = 5;
pub const OVERALL_LIMIT: usize = 20;
pub const RATE_LIMIT_WINDOW_MS: u64 = 60 * 60 * 1000;
pub const MAX_COUNTED_SENDERS: usize = 10_000;
pub const UNKNOWN_SENDER: &str = "unknown";

pub const SENT_MESSAGE: &str = "Thanks. We got your message and will reply by email.";
pub const FOREIGN_PAGE_MESSAGE: &str =
    "Please send this form from the Resellers page of our website.";
pub const NOT_JSON_MESSAGE: &str = "Please send the form as JSON.";
pub const TOO_MANY_FROM_SENDER_MESSAGE: &str =
    "You have sent several messages in a short time. Please try again later.";
/// Logged when the overall limit refuses its first inquiry of a window.
const OVERALL_LIMIT_WARNING: &str =
    "Reseller inquiry: exceeded overall hourly limit; refusing until window ends.";
pub const TOO_MANY_OVERALL_MESSAGE: &str =
    "We are getting more messages than usual. Please try again later.";
pub const NOT_SENT_MESSAGE: &str =
    "We could not send your message just now. Please try again in a few minutes.";
pub const UNREADABLE_INQUIRY_MESSAGE: &str =
    "We could not read your message. Please reload the page and try again.";
pub const INVALID_EMAIL_MESSAGE: &str =
    "Please enter a valid email address, like name@company.com.";
pub const INVALID_WEBSITE_MESSAGE: &str = "Please enter your company's website, like company.com.";

pub const SUBJECT_COMPANY_LIMIT: usize = 80;
pub const RESELLER_INQUIRY_SUBJECT_PREFIX: &str = "Reseller inquiry: ";
pub const REPLY_SUBJECT: &str = "Your reseller inquiry";

// ============================================================================
// Fixed-Window Bounded Rate Limiter (`Utils/FixedWindowRateLimiter.ts`)
// ============================================================================

/// Outcome of checking one request against a `FixedWindowRateLimiter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitDecision {
    pub allowed: bool,
    pub retry_after_seconds: u64,
    pub is_first_refusal_in_window: bool,
}

#[derive(Debug, Clone, Copy)]
struct WindowState {
    started_at_ms: u64,
    count: usize,
    generation: u64,
}

/// Clock source returning milliseconds since UNIX epoch (injectable in tests).
pub type ClockFn = Arc<dyn Fn() -> u64 + Send + Sync>;

/// In-memory bounded fixed-window rate limiter evicting oldest keys in O(1) amortized time.
pub struct FixedWindowRateLimiter {
    limit: usize,
    window_ms: u64,
    max_keys: usize,
    clock: ClockFn,
    state: Mutex<LimiterInner>,
}

impl std::fmt::Debug for FixedWindowRateLimiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixedWindowRateLimiter")
            .field("limit", &self.limit)
            .field("window_ms", &self.window_ms)
            .field("max_keys", &self.max_keys)
            .field("size", &self.size())
            .finish()
    }
}

struct LimiterInner {
    next_gen: u64,
    windows: HashMap<String, WindowState>,
    order: VecDeque<(String, u64)>,
}

fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl FixedWindowRateLimiter {
    /// Creates a new bounded fixed-window rate limiter.
    pub fn new(
        limit: usize,
        window_ms: u64,
        max_keys: usize,
        clock: Option<ClockFn>,
    ) -> Result<Self, String> {
        if limit < 1 || window_ms < 1 {
            return Err("A rate limit needs a limit and a window of 1 or more.".to_string());
        }
        if max_keys < 1 {
            return Err("A rate limit needs room for at least one key.".to_string());
        }
        Ok(Self {
            limit,
            window_ms,
            max_keys,
            clock: clock.unwrap_or_else(|| Arc::new(system_now_ms)),
            state: Mutex::new(LimiterInner {
                next_gen: 0,
                windows: HashMap::new(),
                order: VecDeque::new(),
            }),
        })
    }

    /// Number of currently tracked keys.
    pub fn size(&self) -> usize {
        self.state.lock().windows.len()
    }

    /// Counts one request for `key` and returns whether it is allowed.
    pub fn consume(&self, key: &str) -> RateLimitDecision {
        let now = (self.clock)();
        let mut inner = self.state.lock();

        let needs_reset = match inner.windows.get(key) {
            None => true,
            Some(win) => {
                now < win.started_at_ms || now.saturating_sub(win.started_at_ms) >= self.window_ms
            }
        };

        if needs_reset {
            let LimiterInner { windows, order, .. } = &mut *inner;
            windows.remove(key);
            // Drop stale tombstones at the head so repeated key expirations do not leak memory.
            while let Some((head_key, head_gen)) = order.front() {
                let is_live = windows
                    .get(head_key)
                    .is_some_and(|w| w.generation == *head_gen);
                if is_live {
                    break;
                }
                order.pop_front();
            }
            // Evict oldest keys until there is room. Every tracked key has its own entry in
            // `order`; entries whose key was since reset or evicted are skipped.
            while let Some((oldest_key, oldest_gen)) =
                order.pop_front_if(|_| windows.len() >= self.max_keys)
            {
                if windows
                    .get(&oldest_key)
                    .is_some_and(|w| w.generation == oldest_gen)
                {
                    windows.remove(&oldest_key);
                }
            }
            if order.len() > self.max_keys.saturating_mul(2) {
                order.retain(|(entry_key, entry_gen)| {
                    windows
                        .get(entry_key)
                        .is_some_and(|w| w.generation == *entry_gen)
                });
            }
            inner.next_gen = inner.next_gen.wrapping_add(1);
            let gen = inner.next_gen;
            inner.windows.insert(
                key.to_string(),
                WindowState {
                    started_at_ms: now,
                    count: 0,
                    generation: gen,
                },
            );
            inner.order.push_back((key.to_string(), gen));
        }

        let win = inner.windows.entry(key.to_string()).or_insert(WindowState {
            started_at_ms: now,
            count: 0,
            generation: 0,
        });
        win.count += 1;
        if win.count <= self.limit {
            return RateLimitDecision {
                allowed: true,
                retry_after_seconds: 0,
                is_first_refusal_in_window: false,
            };
        }
        let remaining_ms = win
            .started_at_ms
            .saturating_add(self.window_ms)
            .saturating_sub(now);
        let retry_after = remaining_ms.div_ceil(1000).max(1);
        RateLimitDecision {
            allowed: false,
            retry_after_seconds: retry_after,
            is_first_refusal_in_window: win.count == self.limit + 1,
        }
    }
}

/// Maps a sender IP to its rate-limit key: IPv4 (and embedded IPv4 such as IPv4-mapped,
/// NAT64, 6to4, Teredo) verbatim, native IPv6 collapsed to its `/64` prefix.
pub fn sender_rate_limit_key(client_ip: Option<&str>) -> String {
    let raw = client_ip
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(UNKNOWN_SENDER);
    let cleaned = raw.split('%').next().unwrap_or(raw);
    let client = RateLimitClient::from_client_ip(cleaned);
    client.ipv6_network_64.unwrap_or(client.address)
}

// ============================================================================
// Reseller Inquiry Validation & Email Builder (`Utils/ResellerInquiry.ts`)
// ============================================================================

/// Validated & sanitized reseller inquiry payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResellerInquiry {
    pub name: String,
    pub email: String,
    pub company: String,
    pub website: String,
    pub regions: String,
    pub message: String,
}

/// Result of parsing a reseller inquiry JSON body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResellerInquiryParseResult {
    Valid(ResellerInquiry),
    Invalid {
        field: Option<&'static str>,
        message: String,
    },
    Trap,
}

#[derive(Clone, Copy)]
struct FieldRule {
    field: &'static str,
    label: &'static str,
    required: bool,
    max_len: usize,
    multiline: bool,
    missing_message: &'static str,
}

const FIELD_RULES: &[FieldRule] = &[
    FieldRule {
        field: "name",
        label: "Your name",
        required: true,
        max_len: 100,
        multiline: false,
        missing_message: "Please enter your name.",
    },
    FieldRule {
        field: "email",
        label: "Work email",
        required: true,
        max_len: 254,
        multiline: false,
        missing_message: "Please enter your work email.",
    },
    FieldRule {
        field: "company",
        label: "Company",
        required: true,
        max_len: 150,
        multiline: false,
        missing_message: "Please enter your company's name.",
    },
    FieldRule {
        field: "website",
        label: "Company website",
        required: false,
        max_len: 200,
        multiline: false,
        missing_message: "",
    },
    FieldRule {
        field: "regions",
        label: "Countries or regions you sell in",
        required: true,
        max_len: 200,
        multiline: false,
        missing_message: "Please tell us which countries or regions you sell in.",
    },
    FieldRule {
        field: "message",
        label: "Message",
        required: false,
        max_len: 3000,
        multiline: true,
        missing_message: "",
    },
];

fn is_control_code(cp: u32) -> bool {
    cp <= 0x1f || (0x7f..=0x9f).contains(&cp)
}

fn is_bidi_control(cp: u32) -> bool {
    (0x202a..=0x202e).contains(&cp) || (0x2066..=0x2069).contains(&cp)
}

/// Cleans a single-line input: collapses whitespace to single spaces, removes control & bidi chars.
pub fn clean_single_line(value: &str) -> String {
    let mut cleaned = String::with_capacity(value.len());
    let mut space_pending = false;
    for ch in value.chars() {
        if ch.is_whitespace() {
            space_pending = !cleaned.is_empty();
            continue;
        }
        let cp = ch as u32;
        if is_control_code(cp) || is_bidi_control(cp) {
            continue;
        }
        if space_pending {
            cleaned.push(' ');
            space_pending = false;
        }
        cleaned.push(ch);
    }
    cleaned
}

/// Cleans a multi-line message: cleans each line, trims outer blank lines, collapses runs to 1 blank line.
pub fn clean_multiline(value: &str) -> String {
    let normalized = value
        .replace("\r\n", "\n")
        .replace(['\r', '\u{2028}', '\u{2029}'], "\n");
    let mut lines: Vec<String> = Vec::new();
    let mut blank_pending = false;
    for raw_line in normalized.split('\n') {
        let line = clean_single_line(raw_line);
        if line.is_empty() {
            blank_pending = !lines.is_empty();
            continue;
        }
        if blank_pending {
            lines.push(String::new());
            blank_pending = false;
        }
        lines.push(line);
    }
    lines.join("\n")
}

/// Checks if `value` is an acceptable email address matching `ResellerInquiry.ts`.
pub fn is_acceptable_email_address(value: &str) -> bool {
    let char_len = value.chars().count();
    if !(6..=254).contains(&char_len) {
        return false;
    }
    let Some(at) = value.find('@') else {
        return false;
    };
    if at < 1 || Some(at) != value.rfind('@') {
        return false;
    }
    const SPECIALS: &str = "<>()[]\\,;:\"";
    for ch in value.chars() {
        let cp = ch as u32;
        if ch.is_whitespace() || is_control_code(cp) || is_bidi_control(cp) || SPECIALS.contains(ch)
        {
            return false;
        }
    }
    let local = &value[..at];
    let domain = &value[at + 1..];
    if local.chars().count() > 64
        || local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
    {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    for label in &labels {
        let l_len = label.chars().count();
        if l_len == 0 || l_len > 63 || label.starts_with('-') || label.ends_with('-') {
            return false;
        }
        if !label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || (c as u32) > 0x7f)
        {
            return false;
        }
    }
    let tld = labels[labels.len() - 1];
    tld.chars().count() >= 2 && !tld.chars().all(|c| c.is_ascii_digit())
}

/// Checks if `value` is an acceptable company website (`acme.com` or `https://acme.com/...`).
pub fn is_acceptable_website(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let address = if lower.starts_with("http://") || lower.starts_with("https://") {
        value.to_string()
    } else {
        format!("https://{value}")
    };
    let Ok(parsed) = Url::parse(&address) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    // http(s) URLs always parse with a host.
    let labels: Vec<&str> = parsed.host_str().unwrap_or_default().split('.').collect();
    labels.len() >= 2 && labels.iter().all(|l| !l.is_empty())
}

/// Resolves the configured reseller inbox (`RESELLER_INQUIRY_EMAIL` or `sales@oneuptime.com`).
pub fn read_reseller_inquiry_inbox(configured: Option<&str>) -> (String, Option<String>) {
    let trimmed = configured.map(str::trim).unwrap_or("");
    if !trimmed.is_empty() && is_acceptable_email_address(trimmed) {
        return (trimmed.to_string(), None);
    }
    (
        DEFAULT_RESELLER_INQUIRY_INBOX.to_string(),
        (!trimmed.is_empty()).then(|| trimmed.to_string()),
    )
}

/// Parses and validates a JSON body posted to `POST /resellers/contact`.
pub fn parse_reseller_inquiry(body: &Value) -> ResellerInquiryParseResult {
    let Some(obj) = body.as_object() else {
        return ResellerInquiryParseResult::Invalid {
            field: None,
            message: UNREADABLE_INQUIRY_MESSAGE.to_string(),
        };
    };

    match obj.get(RESELLER_INQUIRY_HONEYPOT_FIELD) {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if s.trim().is_empty() => {}
        _ => return ResellerInquiryParseResult::Trap,
    }

    let mut values: HashMap<&'static str, String> = HashMap::new();
    for rule in FIELD_RULES {
        let raw = match obj.get(rule.field) {
            None | Some(Value::Null) => "",
            Some(Value::String(s)) => s.as_str(),
            Some(_) => {
                return ResellerInquiryParseResult::Invalid {
                    field: Some(rule.field),
                    message: UNREADABLE_INQUIRY_MESSAGE.to_string(),
                };
            }
        };
        if raw.chars().count() > rule.max_len * 2 {
            return ResellerInquiryParseResult::Invalid {
                field: Some(rule.field),
                message: format!(
                    "\"{}\" is too long. Please keep it to {} characters or fewer.",
                    rule.label, rule.max_len
                ),
            };
        }
        let cleaned = if rule.multiline {
            clean_multiline(raw)
        } else {
            clean_single_line(raw)
        };
        if rule.required && cleaned.is_empty() {
            return ResellerInquiryParseResult::Invalid {
                field: Some(rule.field),
                message: rule.missing_message.to_string(),
            };
        }
        if cleaned.chars().count() > rule.max_len {
            return ResellerInquiryParseResult::Invalid {
                field: Some(rule.field),
                message: format!(
                    "\"{}\" is too long. Please keep it to {} characters or fewer.",
                    rule.label, rule.max_len
                ),
            };
        }
        values.insert(rule.field, cleaned);
    }

    let inquiry = ResellerInquiry {
        name: values.remove("name").unwrap_or_default(),
        email: values.remove("email").unwrap_or_default(),
        company: values.remove("company").unwrap_or_default(),
        website: values.remove("website").unwrap_or_default(),
        regions: values.remove("regions").unwrap_or_default(),
        message: values.remove("message").unwrap_or_default(),
    };

    if !is_acceptable_email_address(&inquiry.email) {
        return ResellerInquiryParseResult::Invalid {
            field: Some("email"),
            message: INVALID_EMAIL_MESSAGE.to_string(),
        };
    }
    if !inquiry.website.is_empty() && !is_acceptable_website(&inquiry.website) {
        return ResellerInquiryParseResult::Invalid {
            field: Some("website"),
            message: INVALID_WEBSITE_MESSAGE.to_string(),
        };
    }

    ResellerInquiryParseResult::Valid(inquiry)
}

/// Escapes HTML text and converts `\n` to `<br/>` for the reseller email body.
pub fn message_to_safe_html(message: &str) -> String {
    if message.is_empty() {
        return String::new();
    }
    message
        .split('\n')
        .map(escape_html_text)
        .collect::<Vec<_>>()
        .join("<br/>")
}

fn escape_html_text(input: &str) -> String {
    ou_config::escape::escape_html(input)
}

/// Truncates `text` to at most `limit` Unicode scalar characters with trailing `…`.
pub fn truncate_text(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        return text.to_string();
    }
    let prefix: String = chars[..limit.saturating_sub(1)].iter().collect();
    format!("{}…", prefix.trim_end())
}

/// Builds the email payload sent to `POST /api/notification/email/send`.
pub fn build_reseller_inquiry_email_payload(inquiry: &ResellerInquiry, inbox: &str) -> Value {
    let at = inquiry.email.rfind('@').unwrap_or(0);
    let local_enc = encode_uri_component(&inquiry.email[..at]);
    let dom_enc = encode_uri_component(&inquiry.email[at + 1..]);
    let subj_enc = encode_uri_component(REPLY_SUBJECT);
    let reply_url = format!("mailto:{local_enc}@{dom_enc}?subject={subj_enc}");

    json!({
        "toEmail": inbox,
        "templateType": "ResellerInquiry.hbs",
        "subject": format!(
            "{RESELLER_INQUIRY_SUBJECT_PREFIX}{}",
            truncate_text(&inquiry.company, SUBJECT_COMPANY_LIMIT)
        ),
        "isSubjectLiteral": true,
        "vars": {
            "preheader": format!("{} at {} · {}", inquiry.name, inquiry.company, inquiry.regions),
            "companyName": inquiry.company,
            "companyWebsite": inquiry.website,
            "regions": inquiry.regions,
            "contactName": inquiry.name,
            "contactEmail": inquiry.email,
            "messageHtml": message_to_safe_html(&inquiry.message),
            "replyUrl": reply_url,
        }
    })
}

// ============================================================================
// Same-Origin & JSON Content-Type Guards + HTTP Handler (`ResellerInquiryAPI.ts`)
// ============================================================================

/// Returns `true` when request headers indicate a cross-site browser submission.
pub fn is_foreign_page_request(headers: &HeaderMap, instance_origin: Option<&str>) -> bool {
    if let Some(fetch_site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        let normalized = fetch_site.trim().to_ascii_lowercase();
        if normalized == "cross-site" {
            return true;
        }
    }
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let trimmed = origin.trim();
        if trimmed.eq_ignore_ascii_case("null") {
            return true;
        }
        if let Some(expected) = instance_origin {
            if !trimmed.eq_ignore_ascii_case(expected.trim_end_matches('/')) {
                return true;
            }
        }
    }
    false
}

/// Returns `true` when `Content-Type` has media type `application/json`.
pub fn is_json_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|raw| raw.split(';').next().unwrap_or("").trim())
        .is_some_and(|media| media.eq_ignore_ascii_case("application/json"))
}

/// Async mail sender callback (injectable in tests; defaults to internal notification service HTTP POST).
pub type ResellerMailSender =
    Arc<dyn Fn(Value) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// JSON response payload returned by `POST /resellers/contact`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResellerInquiryAnswer {
    pub sent: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

/// State & rate limiters for `POST /resellers/contact`.
pub struct ResellerInquiryService {
    pub inbox: String,
    pub instance_origin: Option<String>,
    pub per_sender: FixedWindowRateLimiter,
    pub overall: FixedWindowRateLimiter,
    pub send_mail: ResellerMailSender,
}

impl std::fmt::Debug for ResellerInquiryService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResellerInquiryService")
            .field("inbox", &self.inbox)
            .field("instance_origin", &self.instance_origin)
            .finish()
    }
}

impl ResellerInquiryService {
    /// Creates the default production service dispatching mail to `notification_endpoint`.
    pub fn new(
        configured_inbox: Option<&str>,
        instance_origin: Option<String>,
        notification_endpoint: String,
        cluster_key: Option<String>,
    ) -> Result<Self, String> {
        let (inbox, _ignored) = read_reseller_inquiry_inbox(configured_inbox);
        let sender: ResellerMailSender = Arc::new(move |payload: Value| {
            let endpoint = notification_endpoint.clone();
            let key = cluster_key.clone();
            Box::pin(async move {
                ou_http_kit::post_internal_with_cluster_key(
                    &endpoint,
                    key.as_deref(),
                    &payload,
                    Duration::from_secs(15),
                )
                .await
                .map_err(|e| e.to_string())
            })
        });
        Self::with_sender(
            inbox,
            instance_origin,
            PER_SENDER_LIMIT,
            OVERALL_LIMIT,
            RATE_LIMIT_WINDOW_MS,
            None,
            sender,
        )
    }

    /// Creates a configurable `ResellerInquiryService` with custom limits, clock, and mail sender.
    pub fn with_sender(
        inbox: String,
        instance_origin: Option<String>,
        per_sender_limit: usize,
        overall_limit: usize,
        window_ms: u64,
        clock: Option<ClockFn>,
        send_mail: ResellerMailSender,
    ) -> Result<Self, String> {
        Ok(Self {
            inbox,
            instance_origin,
            per_sender: FixedWindowRateLimiter::new(
                per_sender_limit,
                window_ms,
                MAX_COUNTED_SENDERS,
                clock.clone(),
            )?,
            overall: FixedWindowRateLimiter::new(overall_limit, window_ms, 1, clock)?,
            send_mail,
        })
    }

    /// Handles `POST /resellers/contact`.
    pub async fn handle_post(
        &self,
        headers: &HeaderMap,
        client_ip: Option<&str>,
        raw_body: &[u8],
    ) -> Response {
        if is_foreign_page_request(headers, self.instance_origin.as_deref()) {
            return json_answer(
                StatusCode::FORBIDDEN,
                ResellerInquiryAnswer {
                    sent: false,
                    message: FOREIGN_PAGE_MESSAGE.to_string(),
                    field: None,
                },
                None,
            );
        }
        if !is_json_content_type(headers) {
            return json_answer(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                ResellerInquiryAnswer {
                    sent: false,
                    message: NOT_JSON_MESSAGE.to_string(),
                    field: None,
                },
                None,
            );
        }

        let sender_key = sender_rate_limit_key(client_ip);
        let sender_decision = self.per_sender.consume(&sender_key);
        if !sender_decision.allowed {
            return json_answer(
                StatusCode::TOO_MANY_REQUESTS,
                ResellerInquiryAnswer {
                    sent: false,
                    message: TOO_MANY_FROM_SENDER_MESSAGE.to_string(),
                    field: None,
                },
                Some(sender_decision.retry_after_seconds),
            );
        }

        let body_val: Value = match serde_json::from_slice(raw_body) {
            Ok(v) => v,
            Err(_) => {
                return json_answer(
                    StatusCode::BAD_REQUEST,
                    ResellerInquiryAnswer {
                        sent: false,
                        message: UNREADABLE_INQUIRY_MESSAGE.to_string(),
                        field: None,
                    },
                    None,
                );
            }
        };

        let inquiry = match parse_reseller_inquiry(&body_val) {
            ResellerInquiryParseResult::Trap => {
                return json_answer(
                    StatusCode::OK,
                    ResellerInquiryAnswer {
                        sent: true,
                        message: SENT_MESSAGE.to_string(),
                        field: None,
                    },
                    None,
                );
            }
            ResellerInquiryParseResult::Invalid { field, message } => {
                return json_answer(
                    StatusCode::BAD_REQUEST,
                    ResellerInquiryAnswer {
                        sent: false,
                        message,
                        field: field.map(ToString::to_string),
                    },
                    None,
                );
            }
            ResellerInquiryParseResult::Valid(inq) => inq,
        };

        let overall_decision = self.overall.consume("all");
        if !overall_decision.allowed {
            // Once per window: a flood of refusals is not a flood of log lines.
            if overall_decision.is_first_refusal_in_window {
                tracing::warn!("{OVERALL_LIMIT_WARNING}");
            }
            return json_answer(
                StatusCode::TOO_MANY_REQUESTS,
                ResellerInquiryAnswer {
                    sent: false,
                    message: TOO_MANY_OVERALL_MESSAGE.to_string(),
                    field: None,
                },
                Some(overall_decision.retry_after_seconds),
            );
        }

        let mail_payload = build_reseller_inquiry_email_payload(&inquiry, &self.inbox);
        if let Err(err) = (self.send_mail)(mail_payload).await {
            tracing::error!("Reseller inquiry mail dispatch failed: {err}");
            return json_answer(
                StatusCode::BAD_GATEWAY,
                ResellerInquiryAnswer {
                    sent: false,
                    message: NOT_SENT_MESSAGE.to_string(),
                    field: None,
                },
                None,
            );
        }

        json_answer(
            StatusCode::OK,
            ResellerInquiryAnswer {
                sent: true,
                message: SENT_MESSAGE.to_string(),
                field: None,
            },
            None,
        )
    }
}

fn json_answer(
    status: StatusCode,
    body: ResellerInquiryAnswer,
    retry_after_seconds: Option<u64>,
) -> Response {
    let mut resp = (
        status,
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        axum::Json(body),
    )
        .into_response();
    if let Some(sec) = retry_after_seconds {
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(sec));
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::joined;
    use http_body_util::BodyExt;
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::OnceLock;
    use tracing_subscriber::layer::{Context, SubscriberExt};

    thread_local! {
        /// The messages logged on this thread while a capture runs.
        static CAPTURED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    }

    /// Hands every event to the capture running on the thread that logged it, if any.
    struct CaptureLayer;

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for CaptureLayer {
        fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
            let mut message = String::new();
            event.record(
                &mut |_: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                    message.push_str(&format!("{value:?}"));
                },
            );
            CAPTURED.with_borrow_mut(|captured| captured.as_mut().map(|lines| lines.push(message)));
        }
    }

    /// Runs `work` and returns what it logged on this thread.
    ///
    /// The capturing subscriber is the global one, set once, so every callsite is always of
    /// interest to it. A per-test `set_default` subscriber can lose events instead: a callsite
    /// another test thread registers while no subscriber wants it is cached as never enabled.
    async fn capture_logs<F: std::future::Future>(work: F) -> (F::Output, Vec<String>) {
        static INSTALLED: OnceLock<()> = OnceLock::new();
        INSTALLED.get_or_init(|| {
            let subscriber = tracing_subscriber::registry().with(CaptureLayer);
            let _ = tracing::subscriber::set_global_default(subscriber);
        });
        // A callsite cached as never enabled before the subscriber was set is asked again.
        tracing::callsite::rebuild_interest_cache();
        CAPTURED.set(Some(Vec::new()));
        let output = work.await;
        (output, CAPTURED.take().unwrap_or_default())
    }

    #[test]
    fn the_reply_link_encodes_each_part_as_encode_uri_component_does() {
        let inquiry = ResellerInquiry {
            name: "Jane O'Neil".into(),
            email: "jane.o'neil+test@acme.co.kr".into(),
            company: "Acme Korea".into(),
            website: "acme.kr".into(),
            regions: "South Korea".into(),
            message: "Hello".into(),
        };
        let mail = build_reseller_inquiry_email_payload(&inquiry, "sales@oneuptime.com");
        // Utils/ResellerInquiry.ts getReplyMailtoUrl, as Node writes it for this address.
        assert_eq!(
            mail["vars"]["replyUrl"],
            "mailto:jane.o'neil%2Btest@acme.co.kr?subject=Your%20reseller%20inquiry"
        );
    }

    #[test]
    fn rate_limiter_evicts_oldest_and_resets_window_and_buckets_ipv6(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(FixedWindowRateLimiter::new(0, 1000, 10, None).is_err());
        assert!(FixedWindowRateLimiter::new(1, 0, 10, None).is_err());
        assert!(FixedWindowRateLimiter::new(1, 1000, 0, None).is_err());

        let now = Arc::new(AtomicU64::new(10_000));
        let now_clone = now.clone();
        let clock: ClockFn = Arc::new(move || now_clone.load(Ordering::Relaxed));
        let limiter = FixedWindowRateLimiter::new(2, 5_000, 2, Some(clock))?;

        assert!(limiter.consume("a").allowed);
        assert!(limiter.consume("a").allowed);
        let d3 = limiter.consume("a");
        assert!(!d3.allowed);
        assert!(d3.is_first_refusal_in_window);
        assert_eq!(d3.retry_after_seconds, 5);
        let d4 = limiter.consume("a");
        assert!(!d4.allowed);
        assert!(!d4.is_first_refusal_in_window);

        // Evicts oldest key ("a") when inserting 3rd distinct key
        assert!(limiter.consume("b").allowed);
        assert!(limiter.consume("c").allowed);
        assert_eq!(limiter.size(), 2);

        // Window expiry resets count + stale generation skipped during eviction
        now.store(20_000, Ordering::Relaxed);
        assert!(limiter.consume("b").allowed);
        assert!(limiter.consume("d").allowed);
        assert_eq!(limiter.size(), 2);

        // IPv6 /64 bucketing + IPv4-mapped IPv6
        assert_eq!(
            sender_rate_limit_key(Some("2001:db8:abcd:1234::1")),
            "2001:db8:abcd:1234::/64"
        );
        assert_eq!(
            sender_rate_limit_key(Some("2001:db8:abcd:1234:ffff::99")),
            "2001:db8:abcd:1234::/64"
        );
        assert_eq!(sender_rate_limit_key(Some("::ffff:192.0.2.5")), "192.0.2.5");
        assert_eq!(sender_rate_limit_key(Some("203.0.113.10")), "203.0.113.10");
        assert_eq!(sender_rate_limit_key(None), UNKNOWN_SENDER);
        assert_eq!(sender_rate_limit_key(Some("not-an-ip")), "not-an-ip");
        Ok(())
    }

    #[test]
    fn inquiry_validation_sanitization_and_email_builder_cover_all_rules() {
        assert_eq!(
            clean_single_line("  Hello \u{202e} \t\n World\x07  "),
            "Hello World"
        );
        assert_eq!(
            clean_multiline("\n\r\nLine 1\r\n\n\nLine 2\u{2028}Line 3\n\n"),
            "Line 1\n\nLine 2\nLine 3"
        );
        assert_eq!(
            message_to_safe_html("a < b &\nc > \"d\" 'e'"),
            "a &lt; b &amp;<br/>c &gt; &quot;d&quot; &#39;e&#39;"
        );
        assert_eq!(message_to_safe_html(""), "");
        assert_eq!(truncate_text("Short", 10), "Short");
        assert_eq!(truncate_text("Very Long Company Name", 10), "Very Long…");

        assert!(is_acceptable_email_address("jane@company.com"));
        assert!(!is_acceptable_email_address("a@b"));
        assert!(!is_acceptable_email_address("no-at.com"));
        assert!(!is_acceptable_email_address("a@@b.com"));
        assert!(!is_acceptable_email_address("a b@c.com"));
        assert!(!is_acceptable_email_address(".a@c.com"));
        assert!(!is_acceptable_email_address("a@localhost"));
        assert!(!is_acceptable_email_address("a@-bad.com"));
        assert!(!is_acceptable_email_address("a@bad!.com"));
        assert!(!is_acceptable_email_address("a@bad.123"));

        assert!(is_acceptable_website("acme.com"));
        assert!(is_acceptable_website("https://www.acme.co.uk/en"));
        assert!(!is_acceptable_website("https://user:pass@acme.com"));
        assert!(!is_acceptable_website("ftp://acme.com"));
        assert!(!is_acceptable_website("http://[invalid"));
        assert!(!is_acceptable_website("localhost"));

        assert_eq!(
            read_reseller_inquiry_inbox(Some("partners@acme.com")),
            ("partners@acme.com".to_string(), None)
        );
        assert_eq!(
            read_reseller_inquiry_inbox(Some("bad-email")),
            (
                DEFAULT_RESELLER_INQUIRY_INBOX.to_string(),
                Some("bad-email".to_string())
            )
        );

        // Non-object body
        assert!(matches!(
            parse_reseller_inquiry(&json!([])),
            ResellerInquiryParseResult::Invalid { field: None, .. }
        ));
        // Honeypot trap
        assert_eq!(
            parse_reseller_inquiry(&json!({ "contactPreference": "bot" })),
            ResellerInquiryParseResult::Trap
        );
        // Non-string field
        assert!(matches!(
            parse_reseller_inquiry(&json!({ "name": 123 })),
            ResellerInquiryParseResult::Invalid {
                field: Some("name"),
                ..
            }
        ));
        // Way too long raw field
        assert!(matches!(
            parse_reseller_inquiry(&json!({ "name": "x".repeat(250) })),
            ResellerInquiryParseResult::Invalid {
                field: Some("name"),
                ..
            }
        ));
        // Cleaned field exceeds max_len
        assert!(matches!(
            parse_reseller_inquiry(&json!({ "name": "x".repeat(105) })),
            ResellerInquiryParseResult::Invalid {
                field: Some("name"),
                ..
            }
        ));
        // Missing required field
        assert!(matches!(
            parse_reseller_inquiry(&json!({ "name": "   " })),
            ResellerInquiryParseResult::Invalid {
                field: Some("name"),
                ..
            }
        ));
        // Invalid email
        assert!(matches!(
            parse_reseller_inquiry(&json!({
                "name": "Jane",
                "email": "not-an-email",
                "company": "Acme",
                "regions": "EU"
            })),
            ResellerInquiryParseResult::Invalid {
                field: Some("email"),
                ..
            }
        ));
        // Invalid website
        assert!(matches!(
            parse_reseller_inquiry(&json!({
                "name": "Jane",
                "email": "jane@acme.com",
                "company": "Acme",
                "website": "localhost",
                "regions": "EU"
            })),
            ResellerInquiryParseResult::Invalid {
                field: Some("website"),
                ..
            }
        ));
        // Valid inquiry + email payload
        let parsed = parse_reseller_inquiry(&json!({
            "name": "Jane Kim",
            "email": "jane@acme.com",
            "company": "Acme Korea",
            "website": "acme.kr",
            "regions": "South Korea, Japan",
            "message": "Hello\nWorld"
        }));
        let inq = ResellerInquiry {
            name: "Jane Kim".into(),
            email: "jane@acme.com".into(),
            company: "Acme Korea".into(),
            website: "acme.kr".into(),
            regions: "South Korea, Japan".into(),
            message: "Hello\nWorld".into(),
        };
        assert_eq!(parsed, ResellerInquiryParseResult::Valid(inq.clone()));
        let mail = build_reseller_inquiry_email_payload(&inq, "sales@oneuptime.com");
        assert_eq!(mail["toEmail"], "sales@oneuptime.com");
        assert_eq!(mail["subject"], "Reseller inquiry: Acme Korea");
        assert_eq!(mail["vars"]["messageHtml"], "Hello<br/>World");
    }

    #[tokio::test]
    async fn reseller_handler_enforces_origin_json_limits_honeypot_and_dispatch(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ok_sender: ResellerMailSender = Arc::new(|_payload| Box::pin(async { Ok(()) }));
        let svc = ResellerInquiryService::with_sender(
            "sales@oneuptime.com".into(),
            Some("https://oneuptime.com".into()),
            2,
            3,
            60_000,
            None,
            ok_sender,
        )?;

        let mut json_hdrs = HeaderMap::new();
        json_hdrs.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        json_hdrs.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://oneuptime.com"),
        );

        // 1. Foreign Origin -> 403
        let mut foreign = json_hdrs.clone();
        foreign.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert_eq!(
            svc.handle_post(&foreign, Some("1.2.3.4"), b"{}")
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        let mut cross_site = json_hdrs.clone();
        cross_site.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert_eq!(
            svc.handle_post(&cross_site, Some("1.2.3.4"), b"{}")
                .await
                .status(),
            StatusCode::FORBIDDEN
        );

        // 2. Non-JSON Content-Type -> 415
        let mut form = HeaderMap::new();
        form.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        assert_eq!(
            svc.handle_post(&form, Some("1.2.3.4"), b"a=1")
                .await
                .status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );

        // 3. Invalid JSON & invalid inquiry field -> 400
        assert_eq!(
            svc.handle_post(&json_hdrs, Some("1.1.1.1"), b"not-json")
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        let invalid_field_body = serde_json::to_vec(&json!({ "name": "" }))?;
        assert_eq!(
            svc.handle_post(&json_hdrs, Some("1.1.1.3"), &invalid_field_body)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );

        // 4. Honeypot -> 200 without sending
        let trap_body = serde_json::to_vec(&json!({ "contactPreference": "spam" }))?;
        let trap_resp = svc
            .handle_post(&json_hdrs, Some("1.1.1.2"), &trap_body)
            .await;
        assert_eq!(trap_resp.status(), StatusCode::OK);

        // 5. Valid submission -> 200
        let valid_body = serde_json::to_vec(&json!({
            "name": "Jane",
            "email": "jane@acme.com",
            "company": "Acme",
            "regions": "EU"
        }))?;
        let r1 = svc
            .handle_post(&json_hdrs, Some("2.2.2.2"), &valid_body)
            .await;
        assert_eq!(r1.status(), StatusCode::OK);
        let bytes = r1.into_body().collect().await?.to_bytes();
        let ans: ResellerInquiryAnswer = serde_json::from_slice(&bytes)?;
        assert!(ans.sent);

        // 6. Per-sender limit (2) exceeded on 3rd call from same IP -> 429
        assert_eq!(
            svc.handle_post(&json_hdrs, Some("2.2.2.2"), &valid_body)
                .await
                .status(),
            StatusCode::OK
        );
        let r3 = svc
            .handle_post(&json_hdrs, Some("2.2.2.2"), &valid_body)
            .await;
        assert_eq!(r3.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(r3.headers().contains_key(header::RETRY_AFTER));

        // 7. Overall limit (3) exceeded from different IPs -> 429
        assert_eq!(
            svc.handle_post(&json_hdrs, Some("3.3.3.3"), &valid_body)
                .await
                .status(),
            StatusCode::OK
        );
        // 7b. Overall rate limit refused (1st refusal logs warning, 2nd refusal stays quiet)
        assert_eq!(
            svc.handle_post(&json_hdrs, Some("4.4.4.4"), &valid_body)
                .await
                .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            svc.handle_post(&json_hdrs, Some("4.4.4.5"), &valid_body)
                .await
                .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        // Same-origin sec-fetch-site is accepted
        let mut same_site = json_hdrs.clone();
        same_site.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        assert!(!is_foreign_page_request(
            &same_site,
            Some("https://oneuptime.com")
        ));

        // 8. Upstream notification failure -> 502
        let fail_sender: ResellerMailSender =
            Arc::new(|_payload| Box::pin(async { Err("smtp down".into()) }));
        let fail_svc = ResellerInquiryService::with_sender(
            "sales@oneuptime.com".into(),
            None,
            5,
            20,
            60_000,
            None,
            fail_sender,
        )?;
        assert_eq!(
            fail_svc
                .handle_post(&json_hdrs, Some("5.5.5.5"), &valid_body)
                .await
                .status(),
            StatusCode::BAD_GATEWAY
        );

        // 9. Production HTTP mail dispatch (200 OK & 500 error) + Debug + Origin: null
        let _ = format!("{fail_svc:?} {:?}", fail_svc.per_sender);
        let mut null_origin = json_hdrs.clone();
        null_origin.insert(header::ORIGIN, HeaderValue::from_static("null"));
        assert!(is_foreign_page_request(
            &null_origin,
            Some("https://oneuptime.com")
        ));

        let mail_app = axum::Router::new()
            .route("/ok", axum::routing::post(|| async { StatusCode::OK }))
            .route(
                "/fail",
                axum::routing::post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let srv = tokio::spawn(async move {
            axum::serve(listener, mail_app)
                .with_graceful_shutdown(async move {
                    let _ = stop_rx.await;
                })
                .await
        });
        let http_ok = ResellerInquiryService::new(
            Some("partners@oneuptime.com"),
            Some("https://oneuptime.com".into()),
            format!("http://{addr}/ok"),
            Some("test-cluster-key".into()),
        )?;
        assert_eq!(
            http_ok
                .handle_post(&json_hdrs, Some("6.6.6.6"), &valid_body)
                .await
                .status(),
            StatusCode::OK
        );
        let http_err =
            ResellerInquiryService::new(None, None, format!("http://{addr}/fail"), None)?;
        assert_eq!(
            http_err
                .handle_post(&json_hdrs, Some("6.6.6.7"), &valid_body)
                .await
                .status(),
            StatusCode::BAD_GATEWAY
        );
        let _ = stop_tx.send(());
        joined(srv).await??;
        Ok(())
    }

    #[tokio::test]
    async fn only_the_first_overall_refusal_in_a_window_is_logged(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ok_sender: ResellerMailSender = Arc::new(|_payload| Box::pin(async { Ok(()) }));
        let svc = ResellerInquiryService::with_sender(
            "sales@oneuptime.com".into(),
            None,
            5,
            1,
            60_000,
            None,
            ok_sender,
        )?;
        let mut json_hdrs = HeaderMap::new();
        json_hdrs.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        let body = serde_json::to_vec(&json!({
            "name": "Jane",
            "email": "jane@acme.com",
            "company": "Acme",
            "regions": "EU"
        }))?;

        let (statuses, logged) = capture_logs(async {
            let mut statuses = Vec::new();
            for ip in ["10.0.0.1", "10.0.0.2", "10.0.0.3"] {
                statuses.push(svc.handle_post(&json_hdrs, Some(ip), &body).await.status());
            }
            statuses
        })
        .await;

        assert_eq!(
            statuses,
            [
                StatusCode::OK,
                StatusCode::TOO_MANY_REQUESTS,
                StatusCode::TOO_MANY_REQUESTS
            ]
        );
        assert_eq!(logged, [OVERALL_LIMIT_WARNING]);
        Ok(())
    }

    #[test]
    fn fixed_window_rate_limiter_compacts_expired_order_entries(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Arc::new(std::sync::atomic::AtomicU64::new(1_000));
        let clock_now = Arc::clone(&now);
        let limiter = FixedWindowRateLimiter::new(
            5,
            100,
            10,
            Some(Arc::new(move || {
                clock_now.load(std::sync::atomic::Ordering::SeqCst)
            })),
        )?;
        for step in 0..500u64 {
            now.store(1_000 + step * 200, std::sync::atomic::Ordering::SeqCst);
            assert!(limiter.consume("same-sender").allowed);
        }
        assert_eq!(limiter.size(), 1);
        assert!(
            limiter.state.lock().order.len() <= 20,
            "order queue grew unbounded: {}",
            limiter.state.lock().order.len()
        );
        Ok(())
    }

    #[test]
    fn sender_rate_limit_key_unwraps_nat64_6to4_and_teredo_ipv4() {
        assert_eq!(
            sender_rate_limit_key(Some("64:ff9b::198.51.100.7")),
            "198.51.100.7"
        );
        assert_eq!(
            sender_rate_limit_key(Some("2002:cb00:710a::1")),
            "203.0.113.10"
        );
        assert_eq!(
            sender_rate_limit_key(Some("2001:db8:abcd:1234::1%eth0")),
            "2001:db8:abcd:1234::/64"
        );
    }
}
