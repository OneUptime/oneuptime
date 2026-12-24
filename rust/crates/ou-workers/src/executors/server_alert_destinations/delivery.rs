//! Server alert destination HTTP poster, sender, and delivery orchestration.

use super::events::*;
use super::*;
use crate::executors::finding_alerts::{FindingAlertMessage, ServerAlertSubject};
use crate::executors::support::{table, ExecutorDeps};
use chrono::{DateTime, Utc};
use ou_admin::health_history::iso;
use ou_admin::status_health::InstallationHealthLevel;
use ou_config::EnvSource;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgRow, PgService};
use ou_http_kit::{
    classify_ip, is_forbidden_hostname, is_private_hostname, parse_retry_after,
    sign_oneuptime_webhook, trusting_process_roots, AddressTier, PinnedDnsResolver, SsrfError,
    SsrfPolicy, WEBHOOK_PRIVATE_NETWORK_HINT,
};
use ou_notifications::custom_channel::ssrf_policy_from_webhook_env;
use ou_notifications::slack::{markdown_to_slack_mrkdwn, SlackClient, SlackError};
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud, TeamsError};
use ou_notifications::webhook_address::{mask_webhook_address, mask_webhook_address_in};
use ou_runtime::job_places::WaitsOutside;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{redirect, Client};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use url::{Host, Url};
use uuid::Uuid;

// ============================================================================
// Posting to a destination
// ============================================================================

/// What a post came to (`ServerAlertDestinationPostResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct PostResult {
    /// The destination took it: it answered 2xx.
    pub took: bool,
    /// What it answered; 0 when it was not reached.
    pub status_code: u16,
    /// Why it did not take it.
    pub said: Option<String>,
    /// What it answered, as JSON.
    pub data: Option<Value>,
}

impl PostResult {
    pub(super) fn not_taken(said: &str, url: &str, status_code: u16) -> Self {
        Self {
            took: false,
            status_code,
            said: Some(
                mask_webhook_address_in(said, url)
                    .chars()
                    .take(SAID_MAX_LENGTH)
                    .collect(),
            ),
            data: None,
        }
    }
}

/// What a refused answer says (`HTTPErrorResponse.message`): its `data`,
/// `message` or `error`, as text.
pub(super) fn answer_message(body: &[u8]) -> String {
    let Ok(Value::Object(json)) = serde_json::from_slice::<Value>(body) else {
        return String::new();
    };
    for key in ["data", "message", "error"] {
        let message = match json.get(key) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(text)) => text.clone(),
            Some(Value::Object(nested)) => {
                match nested.get("message").or_else(|| nested.get("error")) {
                    Some(Value::String(text)) if !text.is_empty() => text.clone(),
                    _ => Value::Object(nested.clone()).to_string(),
                }
            }
            Some(Value::Array(list)) => Value::Array(list.clone()).to_string(),
            Some(other) => other.to_string(),
        };
        if !message.is_empty() {
            return message;
        }
    }
    String::new()
}

/// What went wrong with a request, in its own words, without its address.
pub(super) fn request_error(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        return format!("timeout of {}ms exceeded", POST_TIMEOUT.as_millis());
    }
    let mut source: Option<&dyn std::error::Error> = std::error::Error::source(err);
    let mut deepest = None;
    while let Some(err) = source {
        deepest = Some(err.to_string());
        source = err.source();
    }
    deepest.unwrap_or_else(|| err.to_string())
}

/// Reads an answer up to [`MAX_RESPONSE_BYTES`].
pub(super) async fn read_answer(mut response: reqwest::Response) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| request_error(&err))? {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(format!(
                "maxContentLength size of {MAX_RESPONSE_BYTES} exceeded"
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Posts to destinations as Node's `ServerAlertDestinationPost` does:
/// the address checked as a webhook's is - a private network only when
/// `ALLOW_PRIVATE_NETWORK_WEBHOOKS` or `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`
/// lets it - and dialed only at the addresses checked; JSON, signed with a
/// secret when there is one; tried again, twice at most, when it was never
/// reached or answered 429 or 5xx.
#[derive(Debug, Clone)]
pub struct DestinationPoster {
    pub(super) policy: SsrfPolicy,
    pub(super) retry_delays: [Duration; 2],
}

impl DestinationPoster {
    /// Under `policy`.
    pub fn new(policy: SsrfPolicy) -> Self {
        Self {
            policy,
            retry_delays: POST_RETRY_DELAYS,
        }
    }

    /// Under the webhook settings of `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self::new(ssrf_policy_from_webhook_env(
            env.get_non_empty("ALLOW_PRIVATE_NETWORK_WEBHOOKS")
                .as_deref(),
            env.get_non_empty("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST")
                .as_deref(),
        ))
    }

    /// Waits `delays` before trying again, in place of 1s and 2s.
    #[must_use]
    pub fn with_retry_delays(mut self, delays: [Duration; 2]) -> Self {
        self.retry_delays = delays;
        self
    }

    /// The address checked, and the addresses it may be dialed at
    /// (`SafeWebhookRequest.resolveTarget`); or why it may not be.
    pub(super) async fn resolve_target(&self, raw_url: &str) -> Result<(Url, Vec<IpAddr>), String> {
        let invalid = || {
            format!("{TARGET_LABEL} is not a valid URL. Use the full address, such as https://example.com.")
        };
        let parsed = Url::parse(raw_url.trim()).map_err(|_| invalid())?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(format!("{TARGET_LABEL} must use http or https protocol."));
        }
        let port = parsed.port_or_known_default().unwrap_or(443);
        // What the address says it is, before any name is resolved: an IP
        // typed as it is, or a name that is never anywhere else.
        let (literal_tier, ips) = match parsed.host() {
            None => return Err(format!("{TARGET_LABEL} must include a host.")),
            Some(Host::Ipv4(ip)) => (Some(classify_ip(IpAddr::V4(ip))), vec![IpAddr::V4(ip)]),
            Some(Host::Ipv6(ip)) => (Some(classify_ip(IpAddr::V6(ip))), vec![IpAddr::V6(ip)]),
            Some(Host::Domain(domain)) if is_forbidden_hostname(domain) => {
                (Some(AddressTier::Forbidden), Vec::new())
            }
            Some(Host::Domain(domain))
                if !self.policy.allow_private_networks
                    && !self.policy.allowlist.iter().any(|e| e.matches_host(domain))
                    && is_private_hostname(domain) =>
            {
                (Some(AddressTier::Private), Vec::new())
            }
            Some(Host::Domain(domain)) => {
                let mut ips: Vec<IpAddr> = Vec::new();
                if let Ok(addresses) = tokio::net::lookup_host((domain, port)).await {
                    for address in addresses {
                        if !ips.contains(&address.ip()) {
                            ips.push(address.ip());
                        }
                    }
                }
                (None, ips)
            }
        };
        match self.policy.validate_url_and_ips(parsed.as_str(), &ips) {
            Ok(url) => Ok((url, ips)),
            Err(SsrfError::InvalidUrl(_)) => Err(invalid()),
            Err(SsrfError::DisallowedProtocol(_)) => {
                Err(format!("{TARGET_LABEL} must use http or https protocol."))
            }
            // An address typed as it is says what it is; one a name resolved
            // to says nothing of what DNS answered.
            Err(SsrfError::Blocked(_)) if literal_tier == Some(AddressTier::Private) => {
                Err(format!(
                    "{TARGET_LABEL} points to a private network address and is not allowed.{WEBHOOK_PRIVATE_NETWORK_HINT}"
                ))
            }
            Err(SsrfError::Blocked(_)) if literal_tier.is_some() => Err(format!(
                "{TARGET_LABEL} points to a private, loopback, or link-local address and is not allowed."
            )),
            Err(_) => Err(format!("{TARGET_LABEL} could not be reached.")),
        }
    }

    /// Posts `body` to `url` (`ServerAlertDestinationPost.send`).
    pub async fn post(
        &self,
        url: &str,
        body: &Value,
        headers: &[(&'static str, String)],
        secret: Option<&str>,
        event_type: Option<&str>,
    ) -> PostResult {
        let (target, ips) = match self.resolve_target(url).await {
            Ok(target) => target,
            Err(said) => return PostResult::not_taken(&said, url, 0),
        };
        let text = body.to_string();
        let mut header_map = HeaderMap::new();
        header_map.insert(
            reqwest::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        header_map.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static(USER_AGENT),
        );
        let mut named: Vec<(HeaderName, String)> = headers
            .iter()
            .map(|(name, value)| (HeaderName::from_static(name), value.clone()))
            .collect();
        if let Some(event_type) = event_type.filter(|event_type| !event_type.is_empty()) {
            named.push((
                HeaderName::from_static("x-oneuptime-event"),
                event_type.to_string(),
            ));
        }
        if let Some(secret) = secret.filter(|secret| !secret.is_empty()) {
            named.push((
                HeaderName::from_static("x-oneuptime-signature"),
                sign_oneuptime_webhook(secret, text.as_bytes()),
            ));
        }
        for (name, value) in named {
            match HeaderValue::from_str(&value) {
                Ok(value) => {
                    header_map.insert(name, value);
                }
                Err(_) => {
                    return PostResult::not_taken(
                        &format!("The {name} header could not be sent."),
                        url,
                        0,
                    )
                }
            }
        }

        let mut builder = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(POST_TIMEOUT);
        if let Some(Host::Domain(domain)) = target.host() {
            builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(domain, ips)));
        }
        let client = match builder.build() {
            Ok(client) => client,
            Err(err) => return PostResult::not_taken(&request_error(&err), url, 0),
        };

        for attempt in 0..=self.retry_delays.len() {
            let backoff = self.retry_delays.get(attempt).copied();
            let response = match client
                .post(target.clone())
                .headers(header_map.clone())
                .body(text.clone())
                .send()
                .outside()
                .await
            {
                Ok(response) => response,
                Err(err) => {
                    // Never reached: tried again. Anything else may have
                    // come after the destination took it.
                    if let (true, Some(backoff)) = (err.is_connect(), backoff) {
                        tokio::time::sleep(backoff).await;
                        continue;
                    }
                    tracing::warn!(
                        "An alert destination at {} could not be reached.",
                        mask_webhook_address(url)
                    );
                    return PostResult::not_taken(&request_error(&err), url, 0);
                }
            };
            let status = response.status();
            let status_code = status.as_u16();
            if status.is_success() {
                let data = read_answer(response)
                    .await
                    .ok()
                    .and_then(|body| serde_json::from_slice::<Value>(&body).ok());
                return PostResult {
                    took: true,
                    status_code,
                    said: None,
                    data,
                };
            }
            if status_code == 429 || status.is_server_error() {
                if let Some(backoff) = backoff {
                    let wait = response
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| parse_retry_after(value, Utc::now(), MAX_RETRY_AFTER))
                        .unwrap_or(backoff);
                    tokio::time::sleep(wait).await;
                    continue;
                }
            }
            tracing::warn!(
                "An alert destination at {} answered {status_code}.",
                mask_webhook_address(url)
            );
            let message = read_answer(response)
                .await
                .map(|body| answer_message(&body))
                .unwrap_or_default();
            let said = if message.is_empty() {
                format!("The receiver answered {status_code}.")
            } else {
                format!("The receiver answered {status_code}: {message}")
            };
            return PostResult::not_taken(&said, url, status_code);
        }
        PostResult::not_taken("The receiver did not take it.", url, 0)
    }
}

// ============================================================================
// Sending to a destination
// ============================================================================

/// Whether a destination took something, and what it said when it did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    /// It took it.
    pub took: bool,
    /// What it said.
    pub said: Option<String>,
}

impl Taken {
    pub(super) fn took() -> Self {
        Self {
            took: true,
            said: None,
        }
    }

    pub(super) fn refused(said: impl Into<String>) -> Self {
        Self {
            took: false,
            said: Some(said.into()),
        }
    }
}

impl From<PostResult> for Taken {
    fn from(posted: PostResult) -> Self {
        Self {
            took: posted.took,
            said: posted.said,
        }
    }
}

/// What a destination's test came to (`ServerAlertDestinationTestResult`):
/// the answer of `POST /global-config/server-alerts/destinations/test`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationTestResult {
    /// It took the test.
    pub took: bool,
    /// What it said.
    pub said: Option<String>,
}

impl DestinationTestResult {
    /// As the Admin Dashboard reads it (`parseTestResult`).
    pub fn to_json(&self) -> Value {
        json!({ "took": self.took, "said": self.said })
    }
}

/// One message to one destination (`ServerAlertDestinationDelivery`).
#[derive(Debug, Clone, Copy)]
pub struct DestinationDelivery<'a> {
    /// The destination.
    pub destination: &'a ServerAlertDestination,
    /// Its events.
    pub events: &'a [DestinationEvent],
    /// The message's title, for a chat.
    pub title: &'a str,
    /// OneUptime Health's address.
    pub health_url: &'a str,
    /// What the destination has open.
    pub open: &'a DestinationOpens,
    /// Now.
    pub now: DateTime<Utc>,
}

/// What a message to a destination came to (`ServerAlertDestinationOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationOutcome {
    /// It took it.
    pub took: bool,
    /// What it said when it did not.
    pub said: Option<String>,
    /// What it has open now.
    pub open: DestinationOpens,
}

/// Where PagerDuty and Opsgenie are posted, by region: Node's own
/// addresses, which a test puts its stand-in in place of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationEndpoints {
    /// PagerDuty's Events API, US and EU.
    pub pagerduty: [String; 2],
    /// Opsgenie's Alert API, US and EU.
    pub opsgenie: [String; 2],
}

impl Default for DestinationEndpoints {
    fn default() -> Self {
        Self {
            pagerduty: PAGERDUTY_EVENTS_URLS.map(str::to_string),
            opsgenie: OPSGENIE_ALERTS_URLS.map(str::to_string),
        }
    }
}

/// The alert a OneUptime project was opened, or why it was not (`ServerAlertOpened`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AlertOpened {
    pub(super) alert_id: Option<String>,
    pub(super) said: Option<String>,
}

/// An id as the API writes it: text, or an `ObjectID`'s `{ value }`.
pub(super) fn read_id(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(id) if !id.is_empty() => Some(id.clone()),
        Value::Object(object) => object
            .get("value")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string),
        _ => None,
    }
}

/// A list's items, as the API answers it (`readList`).
pub(super) fn read_list(data: Option<&Value>) -> Vec<&Map<String, Value>> {
    data.and_then(Value::as_object)
        .and_then(|data| data.get("data"))
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

/// A path segment as `encodeURIComponent` writes it.
pub(super) fn encode_uri_component(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// What a failed database read or write says.
pub(super) fn db_said(err: impl fmt::Display) -> String {
    err.to_string()
}

/// Sends to the destinations (`ServerAlertDestinationSender`): webhooks,
/// PagerDuty, Opsgenie and other OneUptimes through [`DestinationPoster`];
/// Slack and Microsoft Teams through their incoming webhooks; a project on
/// this server through the records' service, its hooks and all.
#[derive(Clone)]
pub struct ServerAlertDestinationSender {
    pub(super) pool: PgPool,
    pub(super) service: Arc<PgService>,
    pub(super) poster: DestinationPoster,
    pub(super) endpoints: DestinationEndpoints,
    pub(super) slack: SlackClient,
    pub(super) teams: MicrosoftTeamsClient,
}

impl fmt::Debug for ServerAlertDestinationSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerAlertDestinationSender")
            .field("poster", &self.poster)
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

impl ServerAlertDestinationSender {
    /// Through the server's own settings.
    pub fn new(deps: &ExecutorDeps) -> Self {
        let cloud =
            MicrosoftTeamsCloud::parse(deps.env.get_non_empty("MICROSOFT_TEAMS_CLOUD").as_deref())
                .unwrap_or(MicrosoftTeamsCloud::Commercial);
        Self {
            pool: deps.pool.clone(),
            service: Arc::clone(&deps.service),
            poster: DestinationPoster::from_env(&deps.env),
            endpoints: DestinationEndpoints::default(),
            slack: SlackClient::new("https://slack.com/api", true),
            teams: MicrosoftTeamsClient::new(cloud, true),
        }
    }

    /// Posts through `poster`.
    #[must_use]
    pub fn with_poster(mut self, poster: DestinationPoster) -> Self {
        self.poster = poster;
        self
    }

    /// Posts PagerDuty's and Opsgenie's events to `endpoints`.
    #[must_use]
    pub fn with_endpoints(mut self, endpoints: DestinationEndpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    /// Posts to Slack and Microsoft Teams wherever their address says, not
    /// only on their own hosts: for a test's stand-in.
    #[must_use]
    pub fn with_chat_hosts_unchecked(mut self) -> Self {
        let mut slack = SlackClient::new("https://slack.com/api", false);
        slack.retry_max_attempts = 0;
        let mut teams = MicrosoftTeamsClient::new(self.teams.cloud, false);
        teams.retry_max_attempts = 0;
        self.slack = slack;
        self.teams = teams;
        self
    }

    /// One message to one destination (`ServerAlertDestinationSender.send`):
    /// a chat is posted one message of every event; anything else is sent
    /// each event, and took it when it took every one.
    pub async fn send(&self, delivery: DestinationDelivery<'_>) -> DestinationOutcome {
        let mut open = delivery.open.clone();
        if matches!(
            delivery.destination.kind,
            DestinationKind::Slack | DestinationKind::MicrosoftTeams
        ) {
            let taken = self
                .send_chat(
                    delivery.destination,
                    &chat_markdown(delivery.title, delivery.events, delivery.health_url),
                )
                .await;
            return DestinationOutcome {
                took: taken.took,
                said: taken.said,
                open,
            };
        }
        let mut took = true;
        let mut said: Option<String> = None;
        for event in delivery.events {
            let taken = self
                .send_event(delivery.destination, event, &mut open, delivery.now)
                .await;
            if !taken.took {
                took = false;
                said = said.or(taken.said);
            }
        }
        DestinationOutcome { took, said, open }
    }

    /// What the destination did not take when it cleared, resolved again
    /// (`ServerAlertDestinationSender.resolvePending`): what it has open now.
    pub async fn resolve_pending(
        &self,
        destination: &ServerAlertDestination,
        open: &DestinationOpens,
        server: &str,
        health_url: &str,
        now: DateTime<Utc>,
    ) -> DestinationOpens {
        let mut open = open.clone();
        let pending: Vec<(String, String)> = open
            .iter()
            .filter(|(_, one)| one.is_resolve_pending)
            .map(|(key, one)| (key.clone(), one.opened_at.clone()))
            .collect();
        for (key, opened_at) in pending {
            let event = DestinationEvent {
                event: DestinationEventType::Cleared,
                finding_key: key.clone(),
                level: InstallationHealthLevel::Fix,
                title: key,
                words: String::new(),
                fix: String::new(),
                admin_url: health_url.to_string(),
                guide_url: None,
                server: server.to_string(),
                at: iso(now),
                opened_at: Some(opened_at),
            };
            self.send_event(destination, &event, &mut open, now).await;
        }
        open
    }

    /// A test of the destination (`ServerAlertDestinationSender.sendTest`):
    /// what opens an incident is resolved at once.
    pub async fn send_test(
        &self,
        destination: &ServerAlertDestination,
        server: &str,
        links: &DestinationLinks,
        now: DateTime<Utc>,
    ) -> DestinationTestResult {
        let event = test_event(server, links, now);
        let health_url = links.health_url();
        let outcome = self
            .send(DestinationDelivery {
                destination,
                events: std::slice::from_ref(&event),
                title: &event.title,
                health_url: &health_url,
                open: &DestinationOpens::new(),
                now,
            })
            .await;
        if outcome.took && opens_incidents(destination) {
            let cleared = DestinationEvent {
                event: DestinationEventType::Cleared,
                ..event.clone()
            };
            let mut open = outcome.open.clone();
            let resolved = self.send_event(destination, &cleared, &mut open, now).await;
            if !resolved.took {
                return DestinationTestResult {
                    took: true,
                    said: Some(format!(
                        "The test was opened, but could not be resolved: {}",
                        resolved.said.as_deref().unwrap_or(NO_REASON)
                    )),
                };
            }
        }
        DestinationTestResult {
            took: outcome.took,
            said: if outcome.took { None } else { outcome.said },
        }
    }

    /// One chat message through a channel's incoming webhook (`sendChat`).
    pub(super) async fn send_chat(
        &self,
        destination: &ServerAlertDestination,
        markdown: &str,
    ) -> Taken {
        let taken = self.post_chat(destination, markdown).await;
        // A channel's address is its credential: never said back.
        Taken {
            took: taken.took,
            said: taken
                .said
                .map(|said| mask_webhook_address_in(&said, &destination.url)),
        }
    }

    pub(super) async fn post_chat(
        &self,
        destination: &ServerAlertDestination,
        markdown: &str,
    ) -> Taken {
        let answered = |code: u16, body: &str| {
            let message = answer_message(body.as_bytes());
            if message.is_empty() {
                Taken::refused(format!("The receiver answered {code}."))
            } else {
                Taken::refused(message)
            }
        };
        if destination.kind == DestinationKind::Slack {
            return match self
                .slack
                .send_incoming_webhook(&destination.url, &markdown_to_slack_mrkdwn(markdown), None)
                .await
            {
                Ok(()) => Taken::took(),
                Err(SlackError::Validation(_)) => Taken::refused(
                    "Slack Webhook URL must start with https://hooks.slack.com/services/",
                ),
                Err(SlackError::Api { code, message }) => answered(
                    code.trim_start_matches("HTTP ").parse().unwrap_or(0),
                    &message,
                ),
                Err(SlackError::Transport(said)) => Taken::refused(said),
            };
        }
        match self
            .teams
            .send_incoming_webhook(&destination.url, "", markdown)
            .await
        {
            Ok(()) => Taken::took(),
            Err(TeamsError::UntrustedWebhookUrl(_)) => Taken::refused(format!(
                "Microsoft Teams Webhook URL must be an https URL on {}.",
                TEAMS_WEBHOOK_DOMAINS.join(" or ")
            )),
            Err(TeamsError::Api {
                status_code,
                message,
                ..
            }) => answered(status_code, &message),
            Err(err) => Taken::refused(err.to_string()),
        }
    }

    /// One event to a destination that is told event by event (`sendEvent`),
    /// keeping what it has open in `open`.
    pub(super) async fn send_event(
        &self,
        destination: &ServerAlertDestination,
        event: &DestinationEvent,
        open: &mut DestinationOpens,
        now: DateTime<Utc>,
    ) -> Taken {
        let opening = is_opening(event);
        let key = event.finding_key.clone();
        match destination.kind {
            DestinationKind::Webhook => self
                .poster
                .post(
                    &destination.url,
                    &webhook_payload(event),
                    &[],
                    Some(&destination.secret),
                    Some(&webhook_event_type(event)),
                )
                .await
                .into(),
            DestinationKind::PagerDuty => {
                let posted: Taken = self
                    .poster
                    .post(
                        &self.endpoints.pagerduty[destination.region.index()],
                        &pagerduty_body(event, &destination.key, !opening),
                        &[],
                        None,
                        None,
                    )
                    .await
                    .into();
                keep_open(open, &key, opening, posted.took, now);
                posted
            }
            DestinationKind::Opsgenie => {
                let alerts_url = &self.endpoints.opsgenie[destination.region.index()];
                let (url, body) = if opening {
                    (alerts_url.clone(), opsgenie_create(event))
                } else {
                    (
                        format!(
                            "{alerts_url}/{}/close?identifierType=alias",
                            encode_uri_component(&opsgenie_alias(event))
                        ),
                        opsgenie_close(event),
                    )
                };
                let posted: Taken = self
                    .poster
                    .post(
                        &url,
                        &body,
                        &[("authorization", format!("GenieKey {}", destination.key))],
                        None,
                        None,
                    )
                    .await
                    .into();
                keep_open(open, &key, opening, posted.took, now);
                posted
            }
            DestinationKind::RemoteOneUptime | DestinationKind::ProjectOnThisServer => {
                let opened = open.get(&key).cloned();
                if opening {
                    if let Some(alert_id) = opened.as_ref().and_then(|one| one.alert_id.clone()) {
                        open.insert(
                            key,
                            DestinationOpen {
                                opened_at: opened
                                    .map(|one| one.opened_at)
                                    .unwrap_or_else(|| iso(now)),
                                alert_id: Some(alert_id),
                                is_resolve_pending: false,
                            },
                        );
                        return Taken::took();
                    }
                    let result = self.open_alert(destination, event).await;
                    if let Some(alert_id) = &result.alert_id {
                        open.insert(
                            key,
                            DestinationOpen {
                                opened_at: iso(now),
                                alert_id: Some(alert_id.clone()),
                                is_resolve_pending: false,
                            },
                        );
                    }
                    return Taken {
                        took: result.alert_id.is_some(),
                        said: result.said,
                    };
                }
                let Some((opened, alert_id)) =
                    opened.and_then(|one| one.alert_id.clone().map(|id| (one, id)))
                else {
                    open.remove(&key);
                    return Taken::took();
                };
                let resolved = self.resolve_alert(destination, &alert_id).await;
                if resolved.took {
                    open.remove(&key);
                } else {
                    open.insert(
                        key,
                        DestinationOpen {
                            is_resolve_pending: true,
                            ..opened
                        },
                    );
                }
                resolved
            }
            DestinationKind::Slack | DestinationKind::MicrosoftTeams => Taken {
                took: false,
                said: None,
            },
        }
    }

    /// Opens an alert in the destination's OneUptime project.
    pub(super) async fn open_alert(
        &self,
        destination: &ServerAlertDestination,
        event: &DestinationEvent,
    ) -> AlertOpened {
        if destination.kind == DestinationKind::RemoteOneUptime {
            return self.open_remote_alert(destination, event).await;
        }
        match self.open_alert_on_this_server(destination, event).await {
            Ok(opened) => opened,
            Err(said) => AlertOpened {
                alert_id: None,
                said: Some(said),
            },
        }
    }

    /// Resolves an alert of the destination's OneUptime project.
    pub(super) async fn resolve_alert(
        &self,
        destination: &ServerAlertDestination,
        alert_id: &str,
    ) -> Taken {
        if destination.kind == DestinationKind::RemoteOneUptime {
            return self.resolve_remote_alert(destination, alert_id).await;
        }
        match self.resolve_alert_on_this_server(alert_id).await {
            Ok(taken) => taken,
            Err(said) => Taken::refused(said),
        }
    }

    /// An alert in a project on this server, at the project's first
    /// severity, labelled and paging the policy chosen
    /// (`ProjectOnThisServerTarget.open`): created as OneUptime creates
    /// one, so its hooks page and notify as they do for any alert.
    pub(super) async fn open_alert_on_this_server(
        &self,
        destination: &ServerAlertDestination,
        event: &DestinationEvent,
    ) -> Result<AlertOpened, String> {
        let project_id = Uuid::parse_str(&destination.project_id)
            .map_err(|_| "The project to open the alert in is not an ID.".to_string())?;
        let severity: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_said)?;
        let Some(severity) = severity else {
            return Ok(AlertOpened {
                alert_id: None,
                said: Some("The project has no alert severity to open the alert at.".to_string()),
            });
        };
        let mut data: PgRow = Map::new();
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert("title".to_string(), json!(alert_title(event)));
        data.insert("description".to_string(), json!(alert_description(event)));
        data.insert("alertSeverityId".to_string(), json!(severity.to_string()));
        data.insert("isCreatedAutomatically".to_string(), json!(true));
        if let Some(label) = self.label_on_this_server(project_id).await {
            data.insert("labels".to_string(), json!([{ "_id": label.to_string() }]));
        }
        if let Ok(policy) = Uuid::parse_str(&destination.on_call_policy_id) {
            data.insert(
                "onCallDutyPolicies".to_string(),
                json!([{ "_id": policy.to_string() }]),
            );
        }
        let created = self
            .service
            .create_with(
                table("Alert")?,
                CreateBy::new(data, InteractionProps::root()),
            )
            .await
            .map_err(db_said)?;
        Ok(AlertOpened {
            alert_id: read_id(created.record.get("_id")),
            said: None,
        })
    }

    /// The project's `oneuptime-server` label, made when it has none (`getLabel`).
    pub(super) async fn label_on_this_server(&self, project_id: Uuid) -> Option<Uuid> {
        let found: Result<Option<Uuid>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Label"
               WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(ONEUPTIME_SERVER_ALERT_LABEL)
        .fetch_optional(&self.pool)
        .await;
        if let Ok(Some(found)) = found {
            return Some(found);
        }
        let mut data: PgRow = Map::new();
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert("name".to_string(), json!(ONEUPTIME_SERVER_ALERT_LABEL));
        data.insert(
            "color".to_string(),
            json!(ONEUPTIME_SERVER_ALERT_LABEL_COLOR),
        );
        data.insert(
            "description".to_string(),
            json!("Alerts OneUptime opens about the server it runs on (Outage Notifications)."),
        );
        let created = self
            .service
            .create_with(
                table("Label").ok()?,
                CreateBy::new(data, InteractionProps::root()),
            )
            .await
            .ok()?;
        read_id(created.record.get("_id")).and_then(|id| Uuid::parse_str(&id).ok())
    }

    /// The alert resolved, by a state timeline entry of the project's
    /// resolved state (`ProjectOnThisServerTarget.resolve`); an alert that is
    /// gone, or resolved already, is taken.
    pub(super) async fn resolve_alert_on_this_server(
        &self,
        alert_id: &str,
    ) -> Result<Taken, String> {
        let alert_id = Uuid::parse_str(alert_id)
            .map_err(|_| "The alert to resolve is not an ID.".to_string())?;
        let project_id: Option<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "projectId" FROM "Alert" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_said)?;
        let Some(project_id) = project_id.flatten() else {
            return Ok(Taken::took());
        };
        let resolved: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertState"
               WHERE "projectId" = $1 AND "isResolvedState" = TRUE AND "deletedAt" IS NULL
               ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_said)?;
        let Some(resolved) = resolved else {
            return Ok(Taken::refused(
                "Resolved Alert State not found for this project",
            ));
        };
        let last: Option<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "alertStateId" FROM "AlertStateTimeline"
               WHERE "alertId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(alert_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_said)?;
        if last.flatten() == Some(resolved) {
            return Ok(Taken::took());
        }
        let mut data: PgRow = Map::new();
        data.insert("alertId".to_string(), json!(alert_id.to_string()));
        data.insert("alertStateId".to_string(), json!(resolved.to_string()));
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert("isOwnerNotified".to_string(), json!(false));
        match self
            .service
            .create_with(
                table("AlertStateTimeline")?,
                CreateBy::new(data, InteractionProps::root()),
            )
            .await
        {
            Ok(_) => Ok(Taken::took()),
            Err(DbError::BadData(message)) if message == SAME_STATE => Ok(Taken::took()),
            Err(err) => Ok(Taken::refused(db_said(err))),
        }
    }

    /// A call to the other OneUptime's API, with its project API key.
    pub(super) async fn call_remote(
        &self,
        destination: &ServerAlertDestination,
        route: &str,
        body: &Value,
    ) -> PostResult {
        self.poster
            .post(
                &format!("{}/api{route}", destination.url.trim_end_matches('/')),
                body,
                &[("apikey", destination.key.clone())],
                None,
                None,
            )
            .await
    }

    /// An alert in a project on another OneUptime (`RemoteOneUptimeTarget.open`).
    pub(super) async fn open_remote_alert(
        &self,
        destination: &ServerAlertDestination,
        event: &DestinationEvent,
    ) -> AlertOpened {
        let severities = self
            .call_remote(
                destination,
                "/alert-severity/get-list",
                &json!({
                    "query": {},
                    "select": {"_id": true, "order": true},
                    "sort": {"order": "ASC"},
                    "limit": 1,
                    "skip": 0,
                }),
            )
            .await;
        if !severities.took {
            return AlertOpened {
                alert_id: None,
                said: severities.said,
            };
        }
        let Some(severity_id) = read_list(severities.data.as_ref())
            .first()
            .and_then(|severity| read_id(severity.get("_id")))
        else {
            return AlertOpened {
                alert_id: None,
                said: Some("The project has no alert severity to open the alert at.".to_string()),
            };
        };
        let label_id = self.remote_label_id(destination).await;
        let mut data = Map::new();
        data.insert("title".to_string(), json!(alert_title(event)));
        data.insert("description".to_string(), json!(alert_description(event)));
        data.insert("alertSeverityId".to_string(), json!(severity_id));
        if let Some(label_id) = label_id {
            data.insert("labels".to_string(), json!([{ "_id": label_id }]));
        }
        if !destination.on_call_policy_id.is_empty() {
            data.insert(
                "onCallDutyPolicies".to_string(),
                json!([{ "_id": destination.on_call_policy_id }]),
            );
        }
        let created = self
            .call_remote(destination, "/alert", &json!({ "data": data }))
            .await;
        if !created.took {
            return AlertOpened {
                alert_id: None,
                said: created.said,
            };
        }
        match read_id(created.data.as_ref().and_then(|data| data.get("_id"))) {
            Some(alert_id) => AlertOpened {
                alert_id: Some(alert_id),
                said: None,
            },
            None => AlertOpened {
                alert_id: None,
                said: Some("The OneUptime did not say which alert it opened.".to_string()),
            },
        }
    }

    /// The other OneUptime's `oneuptime-server` label, made when it has none.
    pub(super) async fn remote_label_id(
        &self,
        destination: &ServerAlertDestination,
    ) -> Option<String> {
        let found = self
            .call_remote(
                destination,
                "/label/get-list",
                &json!({
                    "query": {"name": ONEUPTIME_SERVER_ALERT_LABEL},
                    "select": {"_id": true},
                    "limit": 1,
                    "skip": 0,
                }),
            )
            .await;
        if found.took {
            if let Some(id) = read_list(found.data.as_ref())
                .first()
                .and_then(|label| read_id(label.get("_id")))
            {
                return Some(id);
            }
        }
        let created = self
            .call_remote(
                destination,
                "/label",
                &json!({
                    "data": {
                        "name": ONEUPTIME_SERVER_ALERT_LABEL,
                        "color": ONEUPTIME_SERVER_ALERT_LABEL_COLOR,
                        "description": "Alerts OneUptime opens about a server it runs on (Outage Notifications).",
                    },
                }),
            )
            .await;
        if !created.took {
            return None;
        }
        read_id(created.data.as_ref().and_then(|data| data.get("_id")))
    }

    /// An alert of another OneUptime resolved (`RemoteOneUptimeTarget.resolve`).
    pub(super) async fn resolve_remote_alert(
        &self,
        destination: &ServerAlertDestination,
        alert_id: &str,
    ) -> Taken {
        let states = self
            .call_remote(
                destination,
                "/alert-state/get-list",
                &json!({
                    "query": {"isResolvedState": true},
                    "select": {"_id": true, "order": true},
                    "sort": {"order": "ASC"},
                    "limit": 1,
                    "skip": 0,
                }),
            )
            .await;
        if !states.took {
            return Taken {
                took: false,
                said: states.said,
            };
        }
        let Some(state_id) = read_list(states.data.as_ref())
            .first()
            .and_then(|state| read_id(state.get("_id")))
        else {
            return Taken::refused("The project has no resolved alert state.");
        };
        self.call_remote(
            destination,
            "/alert-state-timeline",
            &json!({ "data": { "alertId": alert_id, "alertStateId": state_id } }),
        )
        .await
        .into()
    }
}

/// What PagerDuty or Opsgenie has open, once an event was posted (`keepOpen`).
pub(super) fn keep_open(
    open: &mut DestinationOpens,
    key: &str,
    is_opening: bool,
    took: bool,
    now: DateTime<Utc>,
) {
    let opened = open.get(key).cloned();
    if is_opening {
        if took {
            open.insert(
                key.to_string(),
                DestinationOpen {
                    opened_at: opened.map(|one| one.opened_at).unwrap_or_else(|| iso(now)),
                    alert_id: None,
                    is_resolve_pending: false,
                },
            );
        }
        return;
    }
    if took {
        open.remove(key);
    } else if let Some(opened) = opened {
        open.insert(
            key.to_string(),
            DestinationOpen {
                is_resolve_pending: true,
                ..opened
            },
        );
    }
}

// ============================================================================
// Telling the destinations
// ============================================================================

/// The destinations, as `ServerAlerts:TellMasterAdmins` tells them
/// (`TellDestinations`): what each has open, read from what was kept, and
/// kept again once it changed.
#[derive(Debug)]
pub struct TellDestinations<'a> {
    pub(super) destinations: Vec<ServerAlertDestination>,
    pub(super) sender: &'a ServerAlertDestinationSender,
    pub(super) server: String,
    pub(super) links: DestinationLinks,
    pub(super) now: DateTime<Utc>,
    pub(super) stored: Value,
    pub(super) state: DestinationState,
}

impl<'a> TellDestinations<'a> {
    /// The destinations, and what `stored` says they have open.
    pub fn new(
        destinations: Vec<ServerAlertDestination>,
        stored: Option<&Value>,
        sender: &'a ServerAlertDestinationSender,
        server: &str,
        links: DestinationLinks,
        now: DateTime<Utc>,
    ) -> Self {
        let state = read_destination_state(stored, &destinations);
        Self {
            destinations,
            sender,
            server: server.to_string(),
            links,
            now,
            stored: stored.cloned().unwrap_or_else(|| json!({})),
            state,
        }
    }

    /// What they have open changed from what was kept.
    pub fn has_state_changed(&self) -> bool {
        destination_state_json(&self.state) != self.stored
    }

    /// Any has anything open.
    pub fn has_open(&self) -> bool {
        !self.state.is_empty()
    }

    /// What they have open, to keep.
    pub fn to_json(&self) -> Value {
        destination_state_json(&self.state)
    }

    /// What they have open.
    pub fn state(&self) -> &DestinationState {
        &self.state
    }

    /// What a destination did not take when it cleared, resolved again
    /// (`TellDestinations.resolvePending`).
    pub async fn resolve_pending(&mut self) {
        let health_url = self.links.health_url();
        for destination in &self.destinations {
            let Some(open) = self.state.get(&destination.id) else {
                continue;
            };
            if !open.values().any(|one| one.is_resolve_pending) {
                continue;
            }
            let open = self
                .sender
                .resolve_pending(destination, open, &self.server, &health_url, self.now)
                .await;
            keep(&mut self.state, &destination.id, open);
        }
    }

    /// A message about OneUptime Health's findings (`TellDestinations.tellFindings`):
    /// whether any destination took it.
    pub async fn tell_findings(&mut self, message: &FindingAlertMessage, title: &str) -> bool {
        let events = from_finding_message(message, &self.server, &self.links, self.now);
        self.tell(ServerAlertSubject::HealthFindings, title, &events)
            .await
    }

    /// A message about one of the server's own subjects
    /// (`TellDestinations.tellSubject`): whether any destination took it.
    pub async fn tell_subject(&mut self, message: &SubjectEventMessage<'_>) -> bool {
        let event = from_subject_message(message, &self.server, &self.links, self.now);
        self.tell(message.subject, message.title, std::slice::from_ref(&event))
            .await
    }

    pub(super) async fn tell(
        &mut self,
        subject: ServerAlertSubject,
        title: &str,
        events: &[DestinationEvent],
    ) -> bool {
        let health_url = self.links.health_url();
        let mut took = false;
        for destination in &self.destinations {
            if !can_carry(destination, subject) {
                continue;
            }
            let open = self.state.get(&destination.id).cloned().unwrap_or_default();
            let outcome = self
                .sender
                .send(DestinationDelivery {
                    destination,
                    events,
                    title,
                    health_url: &health_url,
                    open: &open,
                    now: self.now,
                })
                .await;
            keep(&mut self.state, &destination.id, outcome.open);
            if outcome.took {
                took = true;
            } else {
                tracing::warn!(
                    "The alert destination {} did not take a message about {}: {}",
                    destination.name,
                    subject.name(),
                    outcome.said.as_deref().unwrap_or(NO_REASON)
                );
            }
        }
        took
    }
}

/// What a destination has open kept; nothing kept of one with nothing open.
pub(super) fn keep(state: &mut DestinationState, id: &str, open: DestinationOpens) {
    if open.is_empty() {
        state.remove(id);
    } else {
        state.insert(id.to_string(), open);
    }
}
