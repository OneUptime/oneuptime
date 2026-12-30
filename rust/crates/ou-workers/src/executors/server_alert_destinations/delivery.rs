//! Server alert destination HTTP poster, sender, and delivery orchestration.

use super::events::*;
use super::*;
use crate::executors::finding_alerts::{FindingAlertMessage, ServerAlertSubject};
use crate::executors::support::ExecutorDeps;
use chrono::{DateTime, Utc};
use ou_admin::health_history::iso;
use ou_admin::status_health::InstallationHealthLevel;
use ou_config::EnvSource;
use ou_db_pg::PgService;
use ou_delivery_ledger::{
    DeliveryChannel, DeliveryConfig, DeliveryDestination, DeliveryDispatch, DeliveryProvider,
};
use ou_http_kit::{
    classify_ip, is_forbidden_hostname, is_private_hostname, parse_retry_after, pinned_client,
    sign_oneuptime_webhook, trusting_process_roots, AddressTier, SsrfError, SsrfPolicy,
    WEBHOOK_PRIVATE_NETWORK_HINT,
};
use ou_model_hooks::TEAMS_WEBHOOK_DOMAINS;
use ou_notifications::custom_channel::webhook_ssrf_policy;
use ou_notifications::slack::{markdown_to_slack_mrkdwn, SlackClient, SlackError};
use ou_notifications::teams::{MicrosoftTeamsClient, TeamsError};
use ou_notifications::webhook_address::{mask_webhook_address, mask_webhook_address_in};
use ou_runtime::job_places::WaitsOutside;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{redirect, Client};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use url::{Host, Url};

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

/// What a refused answer says in words (`HTTPErrorResponse.statedMessage`):
/// the first text under `data`, `message` or `error` (or a `message` / `error`
/// nested in one of them), or plain text when the answer is neither JSON nor
/// markup (such as Slack's `no_service`). Never raw JSON or HTML.
pub(super) fn answer_message(body: &[u8]) -> String {
    if let Ok(parsed) = serde_json::from_slice::<Value>(body) {
        let Some(json) = parsed.as_object() else {
            return String::new();
        };
        for key in ["data", "message", "error"] {
            let stated = match json.get(key) {
                Some(Value::String(text)) => Some(text.as_str()),
                Some(Value::Object(nested)) => ["message", "error"].into_iter().find_map(|field| {
                    nested
                        .get(field)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                }),
                _ => None,
            };
            if let Some(text) = stated.map(str::trim).filter(|text| !text.is_empty()) {
                return text.split_whitespace().collect::<Vec<_>>().join(" ");
            }
        }
        return String::new();
    }
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.starts_with(['<', '{', '[']) {
        return String::new();
    }
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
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
        Self::new(webhook_ssrf_policy(env))
    }

    /// Waits `delays` before trying again, in place of 1s and 2s.
    #[cfg(any(test, feature = "testkit"))]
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

        let builder = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(POST_TIMEOUT);
        let client = match pinned_client(builder, &target, ips).build() {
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

/// Whether a destination took something, and what it said when it did not, or not all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    /// It took it.
    pub took: bool,
    /// Why it did not take it, or what it took it without.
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
    /// Why it did not take it, or what did not go as it would have to in an outage.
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
    /// Why it did not take it, or what it took it without.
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
        let teams_cloud = deps.env.get("MICROSOFT_TEAMS_CLOUD");
        Self {
            pool: deps.pool.clone(),
            service: Arc::clone(&deps.service),
            poster: DestinationPoster::from_env(&deps.env),
            endpoints: DestinationEndpoints::default(),
            slack: SlackClient::new("https://slack.com/api", true),
            teams: MicrosoftTeamsClient::of_setting(teams_cloud),
        }
    }

    /// Posts through `poster`.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_poster(mut self, poster: DestinationPoster) -> Self {
        self.poster = poster;
        self
    }

    /// Posts PagerDuty's and Opsgenie's events to `endpoints`.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_endpoints(mut self, endpoints: DestinationEndpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    /// Posts to Slack and Microsoft Teams wherever their address says, not
    /// only on their own hosts: for a test's stand-in.
    #[cfg(any(test, feature = "testkit"))]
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
        let mut all = Taken::took();
        for event in delivery.events {
            let taken = self
                .send_event(delivery.destination, event, &mut open, delivery.now)
                .await;
            // Why it did not take one is said before what it took another without.
            if all.said.is_none() || (all.took && !taken.took) {
                all.said = taken.said;
            }
            all.took &= taken.took;
        }
        DestinationOutcome {
            took: all.took,
            said: all.said,
            open,
        }
    }

    /// What the destination has open and is over, resolved
    /// (`ServerAlertDestinationSender.resolvePending`): what it has open now.
    pub async fn resolve_open(
        &self,
        destination: &ServerAlertDestination,
        open: &DestinationOpens,
        is_over: &IsOver<'_>,
        server: &str,
        health_url: &str,
        now: DateTime<Utc>,
    ) -> DestinationOpens {
        let mut open = open.clone();
        let over: Vec<(String, String)> = open
            .iter()
            .filter(|(key, one)| is_over(key, one))
            .map(|(key, one)| (key.clone(), one.opened_at.clone()))
            .collect();
        for (key, opened_at) in over {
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
        let mut said: Vec<String> = outcome.said.into_iter().collect();
        if outcome.took && opens_incidents(destination) {
            let cleared = DestinationEvent {
                event: DestinationEventType::Cleared,
                ..event.clone()
            };
            let mut open = outcome.open;
            let resolved = self.send_event(destination, &cleared, &mut open, now).await;
            if !resolved.took {
                said.push(format!(
                    "The test was opened, but could not be resolved: {}",
                    resolved.said.as_deref().unwrap_or(NO_REASON)
                ));
            }
        }
        DestinationTestResult {
            took: outcome.took,
            said: (!said.is_empty()).then(|| said.join(" ")),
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
            said: taken.said.map(|said| {
                mask_webhook_address_in(&said, &destination.url)
                    .chars()
                    .take(SAID_MAX_LENGTH)
                    .collect()
            }),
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
            let mut dispatch = DeliveryDispatch::start(DeliveryChannel::Slack)
                .via(DeliveryProvider::Slack)
                .to_destination(DeliveryDestination::IncomingWebhook)
                .on_settings(DeliveryConfig::Server);
            let sent = self
                .slack
                .send_incoming_webhook(&destination.url, &markdown_to_slack_mrkdwn(markdown), None)
                .await;
            dispatch.end_as_sent(sent.is_ok());
            return match sent {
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
        let mut dispatch = DeliveryDispatch::start(DeliveryChannel::MicrosoftTeams)
            .via(DeliveryProvider::MicrosoftTeams)
            .to_destination(DeliveryDestination::IncomingWebhook)
            .on_settings(DeliveryConfig::Server);
        let sent = self
            .teams
            .send_incoming_webhook(&destination.url, "", markdown)
            .await;
        dispatch.end_as_sent(sent.is_ok());
        match sent {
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
                self.send_to_project(destination, event, open, now).await
            }
            DestinationKind::Slack | DestinationKind::MicrosoftTeams => Taken {
                took: false,
                said: None,
            },
        }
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

/// Whether what a destination has open under a key is over.
pub type IsOver<'a> = dyn Fn(&str, &DestinationOpen) -> bool + Send + Sync + 'a;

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
        self.resolve_open(&|_, open| open.is_resolve_pending).await;
    }

    /// What a destination has open under a key that `is_over`, resolved.
    pub async fn resolve_over(&mut self, is_over: &(dyn Fn(&str) -> bool + Send + Sync)) {
        self.resolve_open(&|key, open| !open.is_resolve_pending && is_over(key))
            .await;
    }

    async fn resolve_open(&mut self, is_over: &IsOver<'_>) {
        let health_url = self.links.health_url();
        for destination in &self.destinations {
            let Some(open) = self.state.get(&destination.id) else {
                continue;
            };
            if !open.iter().any(|(key, one)| is_over(key, one)) {
                continue;
            }
            let (server, now) = (&self.server, self.now);
            let open = self
                .sender
                .resolve_open(destination, open, is_over, server, &health_url, now)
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
            let Some(said) = outcome
                .said
                .or_else(|| (!outcome.took).then(|| NO_REASON.to_string()))
            else {
                took = true;
                continue;
            };
            // An alert without its on-call policy may page nobody, so it does not count as told.
            tracing::warn!(
                "The alert destination {} did not take {}a message about {}: {said}",
                destination.name,
                if outcome.took { "all of " } else { "" },
                subject.name()
            );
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
