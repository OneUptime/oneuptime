//! The Meraki dashboard API, as Node's `Meraki/MerakiApiClient`, `MerakiLinkHeader`,
//! `MerakiDeviceList` and `MerakiRegion` use it: a connection's settings, its requests, and
//! the organization, networks and devices every read starts from.
//!
//! Meraki gives an organization ten requests a second, shared by every application that reads
//! it. OneUptime asks for three at most, slows down when told to, and stops at the run's limit
//! of requests and time: the next run carries on. The API key goes to the connection's region
//! and nowhere else - not to where a redirect or a next page points outside it - and is in no
//! message.

use crate::cloud_savings::cloud::FailureKind;
use crate::live_clients::{decrypt_secrets_text, meraki_region_spec, MerakiRegionSpec};
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_runtime::job_places::WaitsOutside;
use ou_workers::execution::JobDeadline;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::IpAddr;
use std::time::{Duration as StdDuration, Instant};
use url::Url;

/// Requests a second (`MERAKI_REQUESTS_PER_SECOND`), and at least
/// (`MERAKI_MIN_REQUESTS_PER_SECOND`).
const MERAKI_REQUESTS_PER_SECOND: f64 = 3.0;
const MERAKI_MIN_REQUESTS_PER_SECOND: f64 = 1.0;
/// Requests a second to a test's own server, which shares no budget.
const TEST_REQUESTS_PER_SECOND: f64 = 1000.0;
const MAX_RATE_LIMIT_RETRIES: u32 = 3;
const MAX_RETRY_AFTER_SECONDS: u64 = 60;
const MAX_SERVER_ERROR_RETRIES: u32 = 2;
const MAX_REDIRECTS: u32 = 3;
const MERAKI_REQUEST_TIMEOUT: StdDuration = StdDuration::from_secs(60);
const MAX_ERROR_BODY_LENGTH: usize = 500;
/// The longest message a failure keeps (`MAX_LLM_PROVIDER_ERROR_LENGTH`).
const MAX_FAILURE_LENGTH: usize = 1000;
const TRUNCATION_MARKER: &str = "... (truncated)";
/// How much of a `Link` header is read (`MAX_LINK_HEADER_LENGTH`).
const MAX_LINK_HEADER_LENGTH: usize = 16 * 1024;
/// A page's size, and the pages one list reads (`LIST_PAGE_SIZE`, `MAX_LIST_PAGES`).
pub const LIST_PAGE_SIZE: usize = 1000;
/// The pages one list reads, at most.
pub const MAX_LIST_PAGES: usize = 50;
/// The path every Meraki dashboard API address is under (`MERAKI_API_BASE_PATH`).
const MERAKI_API_BASE_PATH: &str = "/api/v1";
/// What a secret is shown as (`LlmProviderError.redact`).
const REDACTED: &str = "[REDACTED]";

/// The product types a Meraki device list names (`NETWORK_CONTROLLER_PRODUCT_TYPES`).
pub const NETWORK_CONTROLLER_PRODUCT_TYPES: [&str; 10] = [
    "appliance",
    "camera",
    "campusGateway",
    "cellularGateway",
    "secureConnect",
    "sensor",
    "switch",
    "systemsManager",
    "wireless",
    "wirelessController",
];

/// Meraki's lengths for what it says (`TEXT_LIMITS`, `MAX_CONTROLLER_VALUE_LENGTH`).
mod limits {
    pub(super) const NETWORK_NAME: usize = 128;
    pub(super) const DEVICE_NAME: usize = 128;
    pub(super) const SERIAL: usize = 32;
    pub(super) const CLIENT_MAC: usize = 17;
    pub(super) const NETWORK_ID: usize = 64;
    pub(super) const MODEL: usize = 32;
    pub(super) const IP_ADDRESS: usize = 45;
    pub(super) const FIRMWARE: usize = 100;
    pub(super) const PRODUCT_TYPE: usize = 32;
    pub(super) const ADDRESS: usize = 255;
}

/// The first `max` UTF-16 units of `text` (`substring(0, max)`), never half a character.
pub fn substring_utf16(text: &str, max: usize) -> &str {
    let mut units = 0usize;
    for (index, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max {
            return &text[..index];
        }
    }
    text
}

/// `cleanText` (`MerakiUsageRecords`): every control character a space, runs closed up,
/// trimmed and cut to `limit`.
pub fn meraki_text(value: Option<&Value>, limit: usize) -> String {
    let text = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => return String::new(),
    };
    let text = substring_utf16(&text, limit * 4);
    let mut cleaned = String::new();
    let mut last_was_space = false;
    for ch in text.chars() {
        let code = ch as u32;
        let is_space = code <= 0x20 || code == 0x7f || (0x80..=0x9f).contains(&code);
        if is_space {
            if !last_was_space && !cleaned.is_empty() {
                cleaned.push(' ');
            }
            last_was_space = true;
            continue;
        }
        cleaned.push(ch);
        last_was_space = false;
    }
    substring_utf16(cleaned.trim(), limit).trim().to_string()
}

/// `normalizeMac` (`EndpointAttachmentUtil`): twelve hex digits however written, as
/// `aa:bb:cc:dd:ee:ff`.
pub fn normalize_mac(value: &str) -> Option<String> {
    let mut hex = value.trim().to_lowercase();
    if let Some(rest) = hex.strip_prefix("0x") {
        hex = rest.to_string();
    }
    let hex: String = hex
        .chars()
        .filter(|ch| !matches!(ch, ':' | '-' | '.') && !ch.is_whitespace())
        .collect();
    if hex.len() != 12 || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    Some(
        (0..12)
            .step_by(2)
            .map(|at| &hex[at..at + 2])
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// One of the organization's devices (`NetworkControllerDevice`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ControllerDevice {
    /// Its serial number, upper case.
    pub serial: String,
    /// What Meraki calls it.
    pub name: String,
    /// Its model.
    pub model: String,
    /// Its MAC, `aa:bb:cc:dd:ee:ff`, or empty.
    pub mac: String,
    /// Its LAN address, an IP literal, or empty.
    pub lan_ip: String,
    /// Its firmware.
    pub firmware: String,
    /// What it is (`switch`, `wireless`, ...), or empty.
    pub product_type: String,
    /// Its Meraki network.
    pub controller_network_id: String,
    /// That network's name.
    pub network_name: String,
    /// Its street address.
    pub address: String,
}

/// `readMerakiDevices`: the devices of `/organizations/{id}/devices`, each once by serial,
/// each in a network.
pub fn read_meraki_devices(values: &[Value], networks: &[MerakiNetwork]) -> Vec<ControllerDevice> {
    let names: HashMap<&str, &str> = networks
        .iter()
        .map(|network| (network.id.as_str(), network.name.as_str()))
        .collect();
    let mut seen = HashSet::new();
    let mut devices = Vec::new();
    for device in values.iter().filter_map(Value::as_object) {
        let serial = meraki_text(device.get("serial"), limits::SERIAL).to_uppercase();
        let network_id = meraki_text(device.get("networkId"), limits::NETWORK_ID);
        if serial.is_empty() || network_id.is_empty() || !seen.insert(serial.clone()) {
            continue;
        }
        let lan_ip = meraki_text(device.get("lanIp"), limits::IP_ADDRESS);
        let product_type = meraki_text(device.get("productType"), limits::PRODUCT_TYPE);
        let mac = meraki_text(device.get("mac"), limits::CLIENT_MAC).to_lowercase();
        devices.push(ControllerDevice {
            serial,
            name: meraki_text(device.get("name"), limits::DEVICE_NAME),
            model: meraki_text(device.get("model"), limits::MODEL),
            mac: normalize_mac(&mac).unwrap_or_default(),
            lan_ip: if lan_ip.parse::<IpAddr>().is_ok() {
                lan_ip
            } else {
                String::new()
            },
            firmware: meraki_text(device.get("firmware"), limits::FIRMWARE),
            product_type: if NETWORK_CONTROLLER_PRODUCT_TYPES.contains(&product_type.as_str()) {
                product_type
            } else {
                String::new()
            },
            network_name: names
                .get(network_id.as_str())
                .copied()
                .unwrap_or("")
                .to_string(),
            controller_network_id: network_id,
            address: meraki_text(device.get("address"), limits::ADDRESS),
        });
    }
    devices
}

/// One of the organizations that a key reads (`readOrganizations`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedOrganization {
    /// Its id.
    pub id: String,
    /// Its name, or its id when it has none.
    pub name: String,
    /// Whether its API answers.
    pub is_api_on: bool,
}

/// `readOrganizations`: the organizations of `/organizations`, each once.
pub fn read_organizations(values: &[Value]) -> Vec<ListedOrganization> {
    let mut seen = HashSet::new();
    let mut organizations = Vec::new();
    for organization in values.iter().filter_map(Value::as_object) {
        let id = meraki_text(organization.get("id"), limits::NETWORK_ID);
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let name = meraki_text(organization.get("name"), limits::NETWORK_NAME);
        let is_api_on = organization
            .get("api")
            .and_then(|api| api.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        organizations.push(ListedOrganization {
            name: if name.is_empty() { id.clone() } else { name },
            id,
            is_api_on,
        });
    }
    organizations
}

/// One of the organization's networks (`MerakiNetwork`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MerakiNetwork {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Whether any of its products carries traffic Meraki tells apart.
    pub has_traffic: bool,
    /// Whether any of its products knows what is plugged into it.
    pub has_topology: bool,
}

/// `TRAFFIC_PRODUCT_TYPES`.
const TRAFFIC_PRODUCT_TYPES: [&str; 6] = [
    "appliance",
    "switch",
    "wireless",
    "cellularGateway",
    "wirelessController",
    "campusGateway",
];
/// `TOPOLOGY_PRODUCT_TYPES`.
const TOPOLOGY_PRODUCT_TYPES: [&str; 2] = ["appliance", "switch"];

/// `readNetworks`: the networks of `/organizations/{id}/networks`, each once. One that does
/// not say what it holds may hold anything.
pub fn read_networks(values: &[Value]) -> Vec<MerakiNetwork> {
    let mut seen = HashSet::new();
    let mut networks = Vec::new();
    for network in values.iter().filter_map(Value::as_object) {
        let id = meraki_text(network.get("id"), limits::NETWORK_ID);
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let product_types = network.get("productTypes").and_then(Value::as_array);
        let has_any_of = |types: &[&str]| {
            product_types.is_none_or(|held| {
                held.iter()
                    .filter_map(Value::as_str)
                    .any(|held| types.contains(&held))
            })
        };
        networks.push(MerakiNetwork {
            name: meraki_text(network.get("name"), limits::NETWORK_NAME),
            has_traffic: has_any_of(&TRAFFIC_PRODUCT_TYPES),
            has_topology: has_any_of(&TOPOLOGY_PRODUCT_TYPES),
            id,
        });
    }
    networks
}

/// Where a connection's requests go: its region's dashboard API, or a test's own server.
#[derive(Debug, Clone)]
pub struct MerakiEndpoint {
    base_url: String,
    api_host: String,
    domain: String,
    fixed_origin: Option<String>,
}

impl MerakiEndpoint {
    /// The region's dashboard API (`getMerakiApiBaseUrl`); an unknown region is the global one
    /// (`readNetworkControllerConfig`).
    pub fn of_region(region: &str) -> Self {
        let spec = meraki_region_spec(region)
            .or_else(|| meraki_region_spec("global"))
            .unwrap_or(MerakiRegionSpec {
                key: "global",
                dashboard_host: "dashboard.meraki.com",
                api_base_url: "https://api.meraki.com/api/v1",
                allowed_domain: "meraki.com",
            });
        let api_host = Url::parse(spec.api_base_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or_default();
        Self {
            base_url: spec.api_base_url.to_string(),
            api_host,
            domain: spec.allowed_domain.to_string(),
            fixed_origin: None,
        }
    }

    /// Every request to `origin` (`http://127.0.0.1:PORT`), under `/api/v1`: a test's fake
    /// Meraki.
    #[cfg(any(test, feature = "testkit"))]
    pub fn fixed(origin: &str) -> Self {
        let origin = origin.trim_end_matches('/').to_string();
        let api_host = Url::parse(&origin)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or_default();
        Self {
            base_url: format!("{origin}{MERAKI_API_BASE_PATH}"),
            api_host,
            domain: String::new(),
            fixed_origin: Some(origin),
        }
    }

    /// `isAllowedUrl`: an address of the dashboard API, and nothing else.
    pub fn is_allowed(&self, value: &str) -> bool {
        let Ok(url) = Url::parse(value) else {
            return false;
        };
        if !url.username().is_empty() || url.password().is_some() {
            return false;
        }
        if !url.path().starts_with(&format!("{MERAKI_API_BASE_PATH}/")) {
            return false;
        }
        if let Some(origin) = &self.fixed_origin {
            return url.origin().ascii_serialization() == *origin;
        }
        let host = url.host_str().unwrap_or("").trim().to_ascii_lowercase();
        if url.scheme() != "https" || !matches!(url.port(), None | Some(443)) {
            return false;
        }
        if host.is_empty() || host.ends_with('.') {
            return false;
        }
        if host == self.api_host {
            return true;
        }
        let suffix = format!(".{}", self.domain);
        host.len() > suffix.len() && host.ends_with(&suffix)
    }
}

/// Why a request failed (`LlmProviderError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MerakiFailure {
    /// The sentence a person reads: no key in it.
    pub message: String,
    /// How it is sorted.
    pub kind: FailureKind,
    /// The status Meraki answered with, when it did.
    pub status: Option<u16>,
    /// What Meraki said.
    pub said: String,
}

impl MerakiFailure {
    /// A failure that is no answer of Meraki's.
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind,
            status: None,
            said: String::new(),
        }
    }

    /// `kindFromStatus`.
    fn kind_of_status(status: u16) -> FailureKind {
        match status {
            401 => FailureKind::Authentication,
            403 => FailureKind::Permission,
            404 => FailureKind::Settings,
            429 => FailureKind::RateLimited,
            500.. => FailureKind::Unavailable,
            _ => FailureKind::Other,
        }
    }
}

/// Why a read stopped (`LlmProviderError`, `MerakiBudgetSpent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    /// Meraki, or the way to it, answered so.
    Provider(MerakiFailure),
    /// The run reached its limit of requests or time (`MerakiBudgetSpent`), or its job was told
    /// to stop.
    BudgetSpent,
}

/// `LlmProviderError.redact`, as a key goes: every copy of it hidden, and the text cut.
pub fn redact(text: &str, api_key: &str) -> String {
    let text = if api_key.chars().count() < 4 {
        text.to_string()
    } else {
        text.replace(api_key, REDACTED)
    };
    if text.encode_utf16().count() <= MAX_FAILURE_LENGTH {
        return text;
    }
    let kept = substring_utf16(&text, MAX_FAILURE_LENGTH - TRUNCATION_MARKER.len());
    format!("{kept}{TRUNCATION_MARKER}")
}

/// `readMerakiErrors`: Meraki's `errors`, or the body.
fn read_meraki_errors(body_json: Option<&Value>, body_text: &str) -> String {
    if let Some(errors) = body_json
        .and_then(Value::as_object)
        .and_then(|body| body.get("errors"))
        .and_then(Value::as_array)
    {
        let messages: Vec<&str> = errors
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|error| !error.is_empty())
            .collect();
        if !messages.is_empty() {
            return substring_utf16(&messages.join(" "), MAX_ERROR_BODY_LENGTH).to_string();
        }
    }
    substring_utf16(body_text.trim(), MAX_ERROR_BODY_LENGTH).to_string()
}

/// `RetryAfter.parseSeconds`: seconds, or a date.
fn read_retry_after_seconds(value: Option<&str>, now: DateTime<Utc>) -> Option<u64> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(seconds) = text.parse::<f64>() {
        return (seconds.is_finite() && seconds >= 0.0).then(|| seconds.ceil() as u64);
    }
    let at = DateTime::parse_from_rfc2822(text).ok()?.with_timezone(&Utc);
    Some(((at - now).num_milliseconds().max(0) as u64).div_ceil(1000))
}

/// `parseMerakiLinkHeader`: the `next` page of a `Link` header. An address may hold a comma:
/// it ends at its `>`, not at one.
fn next_link(header: Option<&str>) -> Option<String> {
    let mut rest = substring_utf16(header?, MAX_LINK_HEADER_LENGTH);
    while let Some(open) = rest.find('<') {
        let after_open = &rest[open + 1..];
        let close = after_open.find('>')?;
        let address = after_open[..close].trim();
        let after = &after_open[close + 1..];
        let parameters = after.find('<').map_or(after, |next| &after[..next]);
        let is_next = parameters
            .split(';')
            .filter_map(|parameter| parameter.split_once('='))
            .filter(|(name, _)| name.trim().eq_ignore_ascii_case("rel"))
            .filter_map(|(_, value)| value.split(',').next())
            .any(|value| {
                value
                    .replace('"', "")
                    .split_whitespace()
                    .any(|relation| relation.eq_ignore_ascii_case("next"))
            });
        if is_next && !address.is_empty() {
            return Some(address.to_string());
        }
        rest = after;
    }
    None
}

/// An answer of the API.
#[derive(Debug, Clone)]
pub struct MerakiPage {
    status: u16,
    /// Its body, when it is JSON.
    pub body: Option<Value>,
    next_url: Option<String>,
}

impl MerakiPage {
    /// Its list, or none when it is something else.
    pub fn list(&self) -> &[Value] {
        self.body
            .as_ref()
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// A list and its following pages (`MerakiList`).
#[derive(Debug, Clone, Default)]
pub struct MerakiList {
    /// What it holds.
    pub items: Vec<Value>,
    /// Whether there was more than the pages read.
    pub is_truncated: bool,
}

/// What one run may ask of Meraki (`maxRequests`, `deadlineMs`).
#[derive(Debug, Clone, Copy)]
pub struct MerakiBudget {
    /// Requests, at most.
    pub max_requests: usize,
    /// How long it may go on asking.
    pub max_duration: StdDuration,
}

/// A query string (`buildMerakiQuery`): each name and value encoded, empty ones left out.
pub fn query(params: &[(&str, &str)]) -> String {
    let parts: Vec<String> = params
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

/// `encodeURIComponent`.
pub fn encode(text: &str) -> String {
    const COMPONENT: percent_encoding::AsciiSet = percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');
    percent_encoding::utf8_percent_encode(text, &COMPONENT).to_string()
}

/// `MerakiApiClient`.
#[derive(Debug)]
pub struct MerakiClient {
    http: reqwest::Client,
    endpoint: MerakiEndpoint,
    api_key: String,
    max_requests: usize,
    deadline: Instant,
    /// The deadline of the job the run is part of.
    job: JobDeadline,
    request_timeout: StdDuration,
    requests_per_second: f64,
    slowest: f64,
    last_request_started_at: Option<Instant>,
    used: usize,
    was_rate_limited: bool,
}

impl MerakiClient {
    /// A run's client: its key, where it goes and how much it may ask.
    pub fn new(
        endpoint: MerakiEndpoint,
        api_key: &str,
        budget: MerakiBudget,
    ) -> Result<Self, ListError> {
        // The certificates the server trusts, as every client of the app does (#14233): behind a
        // proxy that inspects TLS, Meraki is reached through them.
        let http = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| {
                ListError::Provider(MerakiFailure::new(
                    FailureKind::Unavailable,
                    format!("Meraki could not be reached: {err}"),
                ))
            })?;
        let (fastest, slowest) = if endpoint.fixed_origin.is_some() {
            (TEST_REQUESTS_PER_SECOND, TEST_REQUESTS_PER_SECOND)
        } else {
            (MERAKI_REQUESTS_PER_SECOND, MERAKI_MIN_REQUESTS_PER_SECOND)
        };
        Ok(Self {
            http,
            endpoint,
            api_key: api_key.to_string(),
            max_requests: budget.max_requests,
            deadline: Instant::now() + budget.max_duration,
            job: JobDeadline::none(),
            request_timeout: MERAKI_REQUEST_TIMEOUT,
            requests_per_second: fastest,
            slowest,
            last_request_started_at: None,
            used: 0,
            was_rate_limited: false,
        })
    }

    /// The same client, waiting this long for each answer (`requestTimeoutInMs`).
    #[must_use]
    pub fn with_request_timeout(mut self, limit: StdDuration) -> Self {
        self.request_timeout = limit;
        self
    }

    /// The same client in a job, which asks nothing more once `job` ends.
    #[must_use]
    pub fn with_deadline(mut self, job: &JobDeadline) -> Self {
        self.job = job.clone();
        self
    }

    /// Requests made (`getRequestCount`).
    pub fn request_count(&self) -> usize {
        self.used
    }

    /// Whether Meraki asked for fewer (`wasRateLimited`).
    pub fn was_rate_limited(&self) -> bool {
        self.was_rate_limited
    }

    fn redact(&self, text: &str) -> String {
        redact(text, &self.api_key)
    }

    /// What `waiting` came to. A run that has to stop before it came does not wait for it.
    async fn in_time<T>(&self, waiting: impl Future<Output = T>) -> Result<T, ListError> {
        tokio::select! {
            biased;
            came = waiting => Ok(came),
            () = self.job.cancelled() => Err(ListError::BudgetSpent),
            () = tokio::time::sleep_until(self.deadline.into()) => Err(ListError::BudgetSpent),
        }
    }

    /// `takeTurn`: within the budget, and spaced as the rate allows.
    async fn take_turn(&mut self) -> Result<(), ListError> {
        let now = Instant::now();
        if self.used >= self.max_requests || now >= self.deadline || self.job.has_passed() {
            return Err(ListError::BudgetSpent);
        }
        let spacing = StdDuration::from_secs_f64(1.0 / self.requests_per_second);
        if let Some(last) = self.last_request_started_at {
            let next = last + spacing;
            if next > now {
                self.in_time(tokio::time::sleep(next - now).outside())
                    .await?;
            }
        }
        let started = Instant::now();
        self.last_request_started_at = Some(match self.last_request_started_at {
            Some(last) => started.max(last + spacing),
            None => started,
        });
        self.used += 1;
        Ok(())
    }

    /// `send`: a GET, tried again once when it could not be made.
    async fn send(
        &mut self,
        url: &str,
        step: &str,
    ) -> Result<(u16, reqwest::header::HeaderMap, String), ListError> {
        let mut attempts = 0;
        loop {
            self.take_turn().await?;
            attempts += 1;
            let request = self
                .http
                .get(url)
                .timeout(self.request_timeout)
                .header("Authorization", format!("Bearer {}", self.api_key))
                .header("Accept", "application/json");
            let answer = async {
                let response = request.send().await?;
                let status = response.status().as_u16();
                let headers = response.headers().clone();
                // A body that breaks off is an answer that did not arrive.
                Ok::<_, reqwest::Error>((status, headers, response.text().await?))
            };
            match self.in_time(answer).await? {
                Ok(answer) => return Ok(answer),
                Err(_) if attempts <= 1 => {
                    self.in_time(tokio::time::sleep(StdDuration::from_secs(1)).outside())
                        .await?;
                }
                Err(err) => {
                    return Err(ListError::Provider(MerakiFailure::new(
                        FailureKind::Unavailable,
                        self.redact(&format!("Meraki {step} did not complete: {err}")),
                    )));
                }
            }
        }
    }

    /// `getUrl`: one page, following redirects within the API, waiting out rate limits and
    /// trying a server error again.
    async fn get_url(&mut self, first_url: &str, step: &str) -> Result<MerakiPage, ListError> {
        let mut url = first_url.to_string();
        let (mut redirects, mut rate_limit_retries, mut server_error_retries) = (0, 0, 0);
        let other = |message: String, status: Option<u16>| {
            ListError::Provider(MerakiFailure {
                status,
                ..MerakiFailure::new(FailureKind::Other, message)
            })
        };
        loop {
            if !self.endpoint.is_allowed(&url) {
                return Err(other(format!(
                    "Meraki's {step} pointed OneUptime to an address outside the Meraki dashboard API ({}); nothing was sent there.",
                    self.endpoint.api_host
                ), None));
            }
            let (status, headers, text) = self.send(&url, step).await?;
            let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
            let body_json: Option<Value> = serde_json::from_str(&text).ok();
            if (200..300).contains(&status) {
                let next_url = match next_link(header("link")) {
                    Some(next) => {
                        let next = resolve(&next, &url);
                        if !self.endpoint.is_allowed(&next) {
                            return Err(other(format!(
                                "Meraki's {step} gave a next page outside the Meraki dashboard API ({}); it was not read.",
                                self.endpoint.api_host
                            ), None));
                        }
                        Some(next)
                    }
                    None => None,
                };
                return Ok(MerakiPage {
                    status,
                    body: body_json,
                    next_url,
                });
            }
            if (300..400).contains(&status) {
                match header("location") {
                    Some(location) if redirects < MAX_REDIRECTS => {
                        redirects += 1;
                        url = resolve(location, &url);
                        continue;
                    }
                    _ => {
                        return Err(other(format!(
                            "Meraki answered the {step} with a redirect OneUptime could not follow (HTTP {status})."
                        ), Some(status)));
                    }
                }
            }
            let said = read_meraki_errors(body_json.as_ref(), &text);
            if status == 429 {
                self.was_rate_limited = true;
                self.requests_per_second = (self.requests_per_second / 2.0).max(self.slowest);
                let retry_after = read_retry_after_seconds(header("retry-after"), Utc::now());
                if rate_limit_retries >= MAX_RATE_LIMIT_RETRIES
                    || retry_after.is_some_and(|seconds| seconds > MAX_RETRY_AFTER_SECONDS)
                {
                    return Err(ListError::Provider(MerakiFailure {
                        message: self.redact(
                            format!(
                                "Meraki asked OneUptime to slow down (HTTP 429) on the {step}: the organization's API budget is in use by other applications too. {said}"
                            )
                            .trim(),
                        ),
                        kind: FailureKind::RateLimited,
                        status: Some(status),
                        said: String::new(),
                    }));
                }
                rate_limit_retries += 1;
                let wait =
                    StdDuration::from_secs(retry_after.unwrap_or(2u64.pow(rate_limit_retries)));
                // The run's time is over before Meraki answers again.
                if Instant::now() + wait >= self.deadline {
                    return Err(ListError::BudgetSpent);
                }
                self.in_time(tokio::time::sleep(wait).outside()).await?;
                continue;
            }
            if status >= 500 && server_error_retries < MAX_SERVER_ERROR_RETRIES {
                server_error_retries += 1;
                let wait = StdDuration::from_secs(u64::from(server_error_retries));
                self.in_time(tokio::time::sleep(wait).outside()).await?;
                continue;
            }
            return Err(ListError::Provider(MerakiFailure {
                message: self.redact(&format!(
                    "Meraki answered the {step} with HTTP {status}: {}",
                    if said.is_empty() {
                        "no reason given"
                    } else {
                        said.as_str()
                    }
                )),
                kind: MerakiFailure::kind_of_status(status),
                status: Some(status),
                said: self.redact(&said),
            }));
        }
    }

    /// `get`: one answer.
    pub async fn get(&mut self, path: &str, step: &str) -> Result<MerakiPage, ListError> {
        let url = format!("{}{path}", self.endpoint.base_url);
        self.get_url(&url, step).await
    }

    /// `getAll`: a list and its following pages, at most `max_pages` of them.
    pub async fn get_all(
        &mut self,
        path: &str,
        step: &str,
        max_pages: usize,
    ) -> Result<MerakiList, ListError> {
        let mut items = Vec::new();
        let mut url = Some(format!("{}{path}", self.endpoint.base_url));
        let mut pages = 0;
        while let Some(next) = url {
            if pages >= max_pages {
                return Ok(MerakiList {
                    items,
                    is_truncated: true,
                });
            }
            let page = self.get_url(&next, step).await?;
            pages += 1;
            match page.body {
                Some(Value::Array(values)) => items.extend(values),
                _ => {
                    return Err(ListError::Provider(MerakiFailure {
                        status: Some(page.status),
                        ..MerakiFailure::new(
                            FailureKind::Other,
                            format!(
                                "Meraki answered the {step} with something that is not a list (HTTP {}).",
                                page.status
                            ),
                        )
                    }));
                }
            }
            url = page.next_url;
        }
        Ok(MerakiList {
            items,
            is_truncated: false,
        })
    }
}

fn resolve(location: &str, base: &str) -> String {
    Url::parse(base)
        .and_then(|base| base.join(location))
        .map(|url| url.to_string())
        .unwrap_or_default()
}

/// The organization a read starts from (`OrganizationDevices`).
#[derive(Debug, Clone, Default)]
pub struct Organization {
    /// Its name.
    pub name: String,
    /// Its networks.
    pub networks: Vec<MerakiNetwork>,
    /// Its devices.
    pub devices: Vec<ControllerDevice>,
    /// Whether those are all of them.
    pub is_device_list_complete: bool,
    /// What the person should know of the reading.
    pub warnings: Vec<String>,
}

impl Organization {
    /// Each network's name, by id.
    pub fn network_names(&self) -> HashMap<String, String> {
        self.networks
            .iter()
            .map(|network| (network.id.clone(), network.name.clone()))
            .collect()
    }
}

/// The path of an organization; `Err` when the connection names none.
pub fn organization_path(settings: &MerakiSettings) -> Result<String, ListError> {
    if settings.organization_id.is_empty() {
        return Err(ListError::Provider(MerakiFailure::new(
            FailureKind::Settings,
            "The connection names no Meraki organization. Edit it and pick one.",
        )));
    }
    Ok(format!(
        "/organizations/{}",
        encode(&settings.organization_id)
    ))
}

/// `readOrganizationDevices`: the organization, its networks and its devices.
pub async fn read_organization(
    client: &mut MerakiClient,
    path: &str,
) -> Result<Organization, ListError> {
    let organization = client.get(path, "organization").await?;
    let name = meraki_text(
        organization
            .body
            .as_ref()
            .and_then(Value::as_object)
            .and_then(|organization| organization.get("name")),
        limits::NETWORK_NAME,
    );
    let page = query(&[("perPage", &LIST_PAGE_SIZE.to_string())]);
    let most = with_commas(LIST_PAGE_SIZE * MAX_LIST_PAGES);
    let mut warnings = Vec::new();
    let networks = client
        .get_all(
            &format!("{path}/networks{page}"),
            "list of networks",
            MAX_LIST_PAGES,
        )
        .await?;
    if networks.is_truncated {
        warnings.push(format!(
            "The organization has more than {most} networks: only the first {most} are read."
        ));
    }
    let networks = read_networks(&networks.items);
    let devices = client
        .get_all(
            &format!("{path}/devices{page}"),
            "list of devices",
            MAX_LIST_PAGES,
        )
        .await?;
    if devices.is_truncated {
        warnings.push(format!(
            "The organization has more than {most} devices: only the first {most} have their details read."
        ));
    }
    Ok(Organization {
        name,
        devices: read_meraki_devices(&devices.items, &networks),
        networks,
        is_device_list_complete: !devices.is_truncated,
        warnings,
    })
}

/// A whole number as English writes it (`toLocaleString("en-US")`).
pub fn with_commas(number: usize) -> String {
    let digits = number.to_string();
    let mut written = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            written.push(',');
        }
        written.push(digit);
    }
    written
}

/// A connection's settings (`NetworkControllerSettings`): its key read and checked.
#[derive(Debug, Clone)]
pub struct MerakiSettings {
    /// The dashboard region.
    pub region: String,
    /// The organization, or empty.
    pub organization_id: String,
    /// The organization's name the connection keeps.
    pub organization_name: String,
    /// The API key.
    pub api_key: String,
}

/// `readMerakiOrganizationId`, as `readNetworkControllerConfig` reads it: letters, digits, `_`
/// and `-`, else none.
pub(super) fn read_organization_id(value: Option<&Value>) -> String {
    let id = match value {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Number(number)) => number.to_string(),
        _ => return String::new(),
    };
    if id.is_empty()
        || id.len() > 64
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return String::new();
    }
    id
}

/// `readMerakiApiKey`.
pub(super) fn read_api_key(value: Option<&Value>) -> Result<String, String> {
    let key = value.and_then(Value::as_str).map(str::trim).unwrap_or("");
    if key.is_empty() {
        return Err("Enter the Meraki dashboard API key. Make one in the Meraki dashboard under Organization > API & Webhooks.".to_string());
    }
    if key.len() < 20 || key.len() > 256 || !key.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
        return Err("This is not a Meraki dashboard API key: a key is 40 letters and digits, with no spaces. Copy it again from the Meraki dashboard.".to_string());
    }
    Ok(key.to_string())
}

/// `getControllerSettings`: the connection's config read without trusting it, its key
/// decrypted and checked. `Err` is a sentence for the person.
pub fn read_meraki_settings(
    config: Option<&Value>,
    secrets_text: Option<&str>,
    env: &EnvSource,
) -> Result<MerakiSettings, String> {
    let empty = Map::new();
    let config = config.and_then(Value::as_object).unwrap_or(&empty);
    let secret = env
        .encryption_secret()
        .unwrap_or_else(|| "secret".to_string());
    let previous = env.previous_encryption_secret();
    let secrets = match secrets_text {
        Some(raw) => decrypt_secrets_text(raw, Some(&secret), previous.as_deref())
            .map_err(|_| "The connection's credentials could not be read.".to_string())?,
        None => Map::new(),
    };
    Ok(MerakiSettings {
        region: config
            .get("region")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string(),
        organization_id: read_organization_id(config.get("organizationId")),
        organization_name: meraki_text(config.get("organizationName"), 100),
        api_key: read_api_key(secrets.get("apiKey"))?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Path;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;
    use axum::Router;
    use ou_workers::execution::DeadlineReason;
    use serde_json::json;
    use tokio::net::TcpListener;

    #[test]
    fn text_and_macs_are_read_as_node_reads_them() {
        assert_eq!(meraki_text(Some(&json!("  a\u{7}\n b  ")), 10), "a b");
        assert_eq!(meraki_text(Some(&json!(12)), 10), "12");
        assert_eq!(meraki_text(Some(&json!(["x"])), 10), "");
        assert_eq!(
            normalize_mac("0xAABB.CCDD.EEFF").as_deref(),
            Some("aa:bb:cc:dd:ee:ff")
        );
        assert_eq!(normalize_mac("aa:bb"), None);
    }

    #[test]
    fn a_next_page_is_read_from_a_link_header_however_it_is_written() {
        let next = |header: &str| next_link(Some(header));
        assert_eq!(
            next("<https://api.meraki.com/a?x=1,2>; rel=next, <https://api.meraki.com/b>; rel=\"prev\""),
            Some("https://api.meraki.com/a?x=1,2".to_string())
        );
        assert_eq!(
            next("<https://api.meraki.com/first>; rel=first, <https://api.meraki.com/n>; rel=\"last next\""),
            Some("https://api.meraki.com/n".to_string())
        );
        assert_eq!(next("<https://api.meraki.com/first>; rel=first"), None);
        assert_eq!(next("<https://api.meraki.com/cut"), None);
        assert_eq!(next_link(None), None);
    }

    #[test]
    fn requests_go_to_the_connection_s_region_only() {
        let canada = MerakiEndpoint::of_region("canada");
        assert!(canada.is_allowed("https://api.meraki.ca/api/v1/organizations/1"));
        assert!(canada.is_allowed("https://n42.meraki.ca/api/v1/organizations/1"));
        for outside in [
            "http://api.meraki.ca/api/v1/organizations/1",
            "https://api.meraki.com/api/v1/organizations/1",
            "https://api.meraki.ca/login/organizations/1",
            "https://evilmeraki.ca/api/v1/organizations/1",
            "https://user@api.meraki.ca/api/v1/organizations/1",
            "https://api.meraki.ca:8443/api/v1/organizations/1",
            "not an address",
        ] {
            assert!(!canada.is_allowed(outside), "{outside}");
        }
        // A region that is none is the global one.
        assert!(MerakiEndpoint::of_region("mars").is_allowed("https://api.meraki.com/api/v1/x"));
    }

    #[test]
    fn a_failure_is_sorted_by_its_status_and_hides_the_key() {
        let kinds: Vec<FailureKind> = [401, 403, 404, 429, 502, 418]
            .into_iter()
            .map(MerakiFailure::kind_of_status)
            .collect();
        assert_eq!(
            kinds,
            vec![
                FailureKind::Authentication,
                FailureKind::Permission,
                FailureKind::Settings,
                FailureKind::RateLimited,
                FailureKind::Unavailable,
                FailureKind::Other,
            ]
        );
        assert_eq!(
            redact("key abcd1234 was refused", "abcd1234"),
            "key [REDACTED] was refused"
        );
        let long = redact(&"x".repeat(5000), "abcd1234");
        assert_eq!(long.len(), MAX_FAILURE_LENGTH);
        assert!(long.ends_with(TRUNCATION_MARKER));
    }

    #[test]
    fn an_organization_is_listed_once_with_its_name_and_whether_its_api_is_on() {
        let listed = read_organizations(&[
            json!({"id": "101", "name": " Acme  Corp ", "api": {"enabled": true}}),
            json!({"id": 202, "name": "", "api": {"enabled": false}}),
            json!({"id": "303", "name": "Branch"}),
            json!({"id": "101", "name": "Acme again"}),
            json!({"id": "   ", "name": "No id"}),
            json!("not an organization"),
        ]);
        let of = |id: &str, name: &str, is_api_on: bool| ListedOrganization {
            id: id.to_string(),
            name: name.to_string(),
            is_api_on,
        };
        assert_eq!(
            listed,
            vec![
                of("101", "Acme Corp", true),
                of("202", "202", false),
                of("303", "Branch", true),
            ]
        );
    }

    #[test]
    fn a_network_says_what_it_can_be_asked() {
        let networks = read_networks(&[
            json!({ "id": "N_1", "name": "Office", "productTypes": ["switch", "camera"] }),
            json!({ "id": "N_2", "name": "Cameras", "productTypes": ["camera"] }),
            json!({ "id": "N_3", "productTypes": ["wireless"] }),
            json!({ "id": "N_4" }),
            json!({ "id": "N_1", "name": "Again" }),
            json!({ "name": "No id" }),
        ]);
        let says: Vec<(&str, bool, bool)> = networks
            .iter()
            .map(|network| {
                (
                    network.id.as_str(),
                    network.has_traffic,
                    network.has_topology,
                )
            })
            .collect();
        assert_eq!(
            says,
            vec![
                ("N_1", true, true),
                ("N_2", false, false),
                ("N_3", true, false),
                ("N_4", true, true),
            ]
        );
    }

    #[test]
    fn a_query_is_encoded_and_a_number_is_written_as_people_write_it() {
        assert_eq!(
            query(&[
                ("t0", "2026-12-17T10:00:00.000Z"),
                ("productTypes[]", "appliance"),
                ("x", "")
            ]),
            "?t0=2026-12-17T10%3A00%3A00.000Z&productTypes%5B%5D=appliance"
        );
        assert_eq!(query(&[]), "");
        assert_eq!(with_commas(50_000), "50,000");
        assert_eq!(with_commas(999), "999");
    }

    #[tokio::test]
    async fn meraki_client_handles_pagination_redirects_retries_errors_and_budget(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/api/v1/organizations/1/devices",
                get(|| async {
                    let mut h = HeaderMap::new();
                    if let Ok(v) = "<devices_p2>; rel=next".parse() {
                        h.insert("link", v);
                    }
                    (
                        StatusCode::OK,
                        h,
                        json!([{"serial": "Q1", "name": "SW-1"}]).to_string(),
                    )
                }),
            )
            .route(
                "/api/v1/organizations/1/devices_p2",
                get(|| async {
                    (
                        StatusCode::OK,
                        json!([{"serial": "Q2", "name": "SW-2"}]).to_string(),
                    )
                }),
            )
            .route(
                "/api/v1/redirect",
                get(|| async {
                    let mut h = HeaderMap::new();
                    if let Ok(v) = "/api/v1/organizations/1/devices_p2".parse() {
                        h.insert("location", v);
                    }
                    (StatusCode::TEMPORARY_REDIRECT, h, String::new())
                }),
            )
            .route(
                "/api/v1/redirect-off-host",
                get(|| async {
                    let mut h = HeaderMap::new();
                    if let Ok(v) = "https://evil.example/api/v1/steal".parse() {
                        h.insert("location", v);
                    }
                    (StatusCode::TEMPORARY_REDIRECT, h, String::new())
                }),
            )
            .route(
                "/api/v1/bad-link",
                get(|| async {
                    let mut h = HeaderMap::new();
                    if let Ok(v) = "<https://evil.example/api/v1/next>; rel=next".parse() {
                        h.insert("link", v);
                    }
                    (StatusCode::OK, h, "[]".to_string())
                }),
            )
            .route(
                "/api/v1/not-array",
                get(|| async { (StatusCode::OK, json!({"ok": true}).to_string()) }),
            )
            .route(
                "/api/v1/rate-limit-long",
                get(|| async {
                    let mut h = HeaderMap::new();
                    if let Ok(v) = "999".parse() {
                        h.insert("retry-after", v);
                    }
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        h,
                        json!({"errors": ["rate limit hit"]}).to_string(),
                    )
                }),
            )
            .route(
                "/api/v1/status/{code}",
                get(|Path(code): Path<u16>| async move {
                    let st = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST);
                    (
                        st,
                        json!({"errors": ["denied with key secret-api-key"]}).to_string(),
                    )
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let endpoint = MerakiEndpoint::fixed(&format!("http://{addr}"));
        assert!(endpoint.is_allowed(&format!("http://{addr}/api/v1/organizations/1/devices")));
        assert!(!endpoint.is_allowed("https://evil.example/api/v1/x"));
        let prod_ep = MerakiEndpoint::of_region("global");
        assert!(prod_ep.is_allowed("https://api.meraki.com/api/v1/organizations"));
        assert!(prod_ep.is_allowed("https://n123.meraki.com/api/v1/organizations"));
        assert!(!prod_ep.is_allowed("http://api.meraki.com/api/v1/organizations"));

        let mut client = MerakiClient::new(
            endpoint.clone(),
            "secret-api-key",
            MerakiBudget {
                max_requests: 20,
                max_duration: StdDuration::from_secs(10),
            },
        )
        .map_err(|e| format!("{e:?}"))?;

        // Multi-page get_all + truncation
        let list = client
            .get_all("/organizations/1/devices", "devices", 5)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(list.items.len(), 2);
        assert!(!list.is_truncated);
        let trunc = client
            .get_all("/organizations/1/devices", "devices", 1)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(trunc.items.len(), 1);
        assert!(trunc.is_truncated);

        // Safe same-origin redirect works; off-host redirect & off-host Link next refused
        let redir = client
            .get("/redirect", "redir")
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(redir.status, 200);
        assert!(client.get("/redirect-off-host", "off").await.is_err());
        assert!(client.get("/bad-link", "bad-link").await.is_err());
        assert!(client.get_all("/not-array", "not-arr", 2).await.is_err());

        // 429 with long Retry-After immediately fails RateLimited + sets was_rate_limited
        let rl = client.get("/rate-limit-long", "rl").await;
        assert!(
            matches!(rl, Err(ListError::Provider(ref f)) if f.kind == FailureKind::RateLimited)
        );
        assert!(client.was_rate_limited());

        // 403 redacts api_key
        let err403 = client.get("/status/403", "perm").await;
        assert!(
            matches!(err403, Err(ListError::Provider(ref f)) if f.kind == FailureKind::Permission && !f.message.contains("secret-api-key"))
        );
        assert!(client.request_count() >= 6);

        // Budget exhausted
        let mut tiny = MerakiClient::new(
            endpoint,
            "secret-api-key",
            MerakiBudget {
                max_requests: 0,
                max_duration: StdDuration::from_secs(10),
            },
        )
        .map_err(|e| format!("{e:?}"))?;
        assert!(matches!(
            tiny.get("/organizations/1/devices", "b").await,
            Err(ListError::BudgetSpent)
        ));

        // read_meraki_settings helper
        let mut env = EnvSource::new();
        env.set("ENCRYPTION_SECRET", "enc-key");
        let meraki_key = "0123456789abcdef0123456789abcdef01234567";
        let enc = ou_crypto::encrypt(&format!(r#"{{"apiKey":"{meraki_key}"}}"#), "enc-key");
        let parsed = read_meraki_settings(
            Some(&json!({"region": "eu", "organizationId": "99", "organizationName": "Acme"})),
            Some(&enc),
            &env,
        )
        .map_err(|e| e.to_string())?;
        assert_eq!(parsed.api_key, meraki_key);
        assert_eq!(parsed.organization_id, "99");
        Ok(())
    }

    #[tokio::test]
    async fn a_wait_that_ends_after_the_run_s_time_is_not_begun(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .fallback(|| async { (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "60")], "{}") });
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = MerakiEndpoint::fixed(&format!("http://{}", listener.local_addr()?));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let mut client = MerakiClient::new(
            endpoint,
            "secret-api-key",
            MerakiBudget {
                max_requests: 20,
                max_duration: StdDuration::from_secs(10),
            },
        )
        .map_err(|e| format!("{e:?}"))?;

        let asked_at = Instant::now();
        let answer = client.get("/organizations", "list of organizations").await;
        assert!(matches!(answer, Err(ListError::BudgetSpent)), "{answer:?}");
        assert!(asked_at.elapsed() < StdDuration::from_secs(9));
        assert!(client.was_rate_limited());
        assert_eq!(client.request_count(), 1);
        Ok(())
    }

    /// A Meraki that has `job` told to stop as soon as it is asked for something. On `/busy` it
    /// then asks to be left alone for a while; nothing else is ever answered.
    async fn meraki_as_the_job_stops(job: JobDeadline) -> Result<MerakiEndpoint, std::io::Error> {
        let app = Router::new().fallback(move |uri: axum::http::Uri| {
            let job = job.clone();
            async move {
                job.end(DeadlineReason::Shutdown("the server stops".to_string()));
                if !uri.path().ends_with("/busy") {
                    std::future::pending::<()>().await;
                }
                (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "50")], "{}")
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = MerakiEndpoint::fixed(&format!("http://{}", listener.local_addr()?));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(endpoint)
    }

    /// Told to stop, or at the end of its time, a run waits neither for the answer to a request
    /// nor until Meraki may be asked again.
    #[tokio::test]
    async fn a_run_that_has_to_stop_waits_for_nothing() -> Result<(), Box<dyn std::error::Error>> {
        for (path, is_told, seconds) in [
            ("/busy", true, 300),
            ("/silent", true, 300),
            ("/silent", false, 1),
        ] {
            let job = JobDeadline::none();
            let endpoint = meraki_as_the_job_stops(job.clone()).await?;
            let budget = MerakiBudget {
                max_requests: 20,
                max_duration: StdDuration::from_secs(seconds),
            };
            let mut client = MerakiClient::new(endpoint, "secret-api-key", budget)
                .map_err(|e| format!("{e:?}"))?;
            if is_told {
                client = client.with_deadline(&job);
            }
            // A request is given up after a minute at the earliest.
            let answer = tokio::time::timeout(
                StdDuration::from_secs(30),
                client.get(path, "list of organizations"),
            )
            .await
            .map_err(|_| format!("{path} was waited for"))?;
            assert!(matches!(answer, Err(ListError::BudgetSpent)), "{answer:?}");
            assert_eq!(client.request_count(), 1, "{path}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn coverage_push_meraki_edge_cases_and_errors() -> Result<(), Box<dyn std::error::Error>>
    {
        // Pure helpers: read_meraki_errors, read_retry_after_seconds, organization_path, read_organization_id, read_api_key
        assert_eq!(read_meraki_errors(None, "plain body"), "plain body");
        assert_eq!(
            read_meraki_errors(Some(&json!({"errors": ["  ", "e1", "e2"]})), ""),
            "e1 e2"
        );
        let now = DateTime::parse_from_rfc3339("2026-12-17T10:00:00Z")?.with_timezone(&Utc);
        assert_eq!(read_retry_after_seconds(Some("30"), now), Some(30));
        assert!(read_retry_after_seconds(Some("Thu, 17 Dec 2026 10:01:00 GMT"), now).is_some());
        assert_eq!(read_retry_after_seconds(Some("invalid"), now), None);
        assert_eq!(read_organization_id(Some(&json!(12345))), "12345");
        assert_eq!(read_organization_id(Some(&json!("bad/id!"))), "");
        assert_eq!(read_organization_id(None), "");

        let empty_org = MerakiSettings {
            region: "global".to_string(),
            organization_id: String::new(),
            organization_name: String::new(),
            api_key: "0123456789abcdef0123456789abcdef01234567".to_string(),
        };
        assert!(organization_path(&empty_org).is_err());
        assert!(read_api_key(Some(&json!(""))).is_err());
        assert!(read_api_key(Some(&json!("short"))).is_err());
        assert!(read_meraki_settings(None, None, &EnvSource::new()).is_err());

        // Redirect without location + empty error body + read_organization + connection refused retry
        let app = Router::new()
            .route(
                "/api/v1/bad-redir",
                get(|| async { (StatusCode::FOUND, String::new()) }),
            )
            .route(
                "/api/v1/empty-err",
                get(|| async { (StatusCode::BAD_REQUEST, String::new()) }),
            )
            .route(
                "/api/v1/organizations/1",
                get(|| async { (StatusCode::OK, json!({"name": "OrgOne"}).to_string()) }),
            )
            .route(
                "/api/v1/organizations/1/networks",
                get(|| async {
                    (
                        StatusCode::OK,
                        json!([{"id": "N1", "name": "Main"}]).to_string(),
                    )
                }),
            )
            .route(
                "/api/v1/organizations/1/devices",
                get(|| async {
                    (
                        StatusCode::OK,
                        json!([{"serial": "S1", "name": "D1", "networkId": "N1"}]).to_string(),
                    )
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let endpoint = MerakiEndpoint::fixed(&format!("http://{addr}"));
        if let Ok(mut client) = MerakiClient::new(
            endpoint,
            "0123456789abcdef0123456789abcdef01234567",
            MerakiBudget {
                max_requests: 20,
                max_duration: StdDuration::from_secs(10),
            },
        ) {
            assert!(client.get("/bad-redir", "bad-redir").await.is_err());
            assert!(client.get("/empty-err", "empty-err").await.is_err());
            let org = read_organization(&mut client, "/organizations/1").await;
            assert!(org.is_ok_and(|o| o.name == "OrgOne" && o.network_names().len() == 1));
        }

        // Non-fixed region endpoint initializes production pacing
        assert!(MerakiClient::new(
            MerakiEndpoint::of_region("eu"),
            "0123456789abcdef0123456789abcdef01234567",
            MerakiBudget {
                max_requests: 1,
                max_duration: StdDuration::from_secs(1),
            },
        )
        .is_ok());

        // Connection refused retries once then fails Unavailable
        if let Ok(mut dead) = MerakiClient::new(
            MerakiEndpoint::fixed("http://127.0.0.1:1"),
            "0123456789abcdef0123456789abcdef01234567",
            MerakiBudget {
                max_requests: 5,
                max_duration: StdDuration::from_secs(5),
            },
        ) {
            assert!(matches!(
                dead.get("/organizations/1", "dead").await,
                Err(ListError::Provider(f)) if f.kind == FailureKind::Unavailable
            ));
        }
        Ok(())
    }
}
