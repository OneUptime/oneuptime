//! CrowdSec Local API (LAPI) client & blocklist destination
//! (`CrowdSecLapiClient.ts`, `CrowdSecBlockDestination.ts`, `CrowdSecBlockDestinationSource.ts`,
//! `CrowdSecBlocking.ts`, `CrowdSecDecisions.ts`).

use super::defender::decrypt_secrets_json;
use super::types::{
    provider_name, BlockEntry, DestinationAdapter, DestinationCapacity, DestinationError, EndMove,
    HeldItem, SupportVerdict, WriteResult,
};
use super::unusable::UnusableDestination;
use crate::security_cloud_waf::types::SecurityBlockReason;
use crate::security_data_hooks::network_address_block::{
    parse as parse_block, NetworkAddressBlock,
};
use crate::security_data_hooks::security_block_rules::{value_key, Action, IndicatorType};
use crate::security_protected_addresses::overlaps;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http::Method;
use ou_http_kit::TlsOptions;
use ou_security_connectors::crowdsec::normalize_lapi_url;
use ou_security_connectors::response_http::{failure, send, REQUEST_TIMEOUT};
use ou_security_connectors::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

/// Scenario written on OneUptime's CrowdSec decisions (`CROWDSEC_ONEUPTIME_SCENARIO`).
pub const CROWDSEC_ONEUPTIME_SCENARIO: &str = "oneuptime/blocklist";
/// Origin written on OneUptime's CrowdSec decisions (`CROWDSEC_ONEUPTIME_ORIGIN`).
pub const CROWDSEC_ONEUPTIME_ORIGIN: &str = "cscli";
/// Alert kind written on OneUptime's CrowdSec alerts (`CROWDSEC_ONEUPTIME_ALERT_KIND`).
pub const CROWDSEC_ONEUPTIME_ALERT_KIND: &str = "cscli";

const CROWDSEC_META_CONNECTION: &str = "oneuptime_connection";
const CROWDSEC_META_BLOCK: &str = "oneuptime_block";
const CROWDSEC_META_ENDS: &str = "oneuptime_ends";
const CROWDSEC_ENDS_WHEN_LIFTED: &str = "lifted";

const CROWDSEC_DECISION_BAN: &str = "ban";
const CROWDSEC_DECISION_CAPTCHA: &str = "captcha";

const CROWDSEC_DECISIONS_PER_REQUEST: usize = 100;
const DAY_IN_MS: i64 = 24 * 60 * 60 * 1000;
/// Rolling decision duration for permanent ("until lifted") blocks: 7 days.
pub const CROWDSEC_UNTIL_LIFTED_IN_MS: i64 = 7 * DAY_IN_MS;
/// Renewal threshold for rolling decisions: renew once <= 3 days remain.
pub const CROWDSEC_RENEW_WHEN_LEFT_IN_MS: i64 = 3 * DAY_IN_MS;

/// Localized CrowdSec not-held reason templates (`CROWDSEC_NOT_HELD_SENTENCES`).
pub mod crowdsec_reasons {
    /// Challenge attempted without `challengeWithCaptcha`.
    pub const CANNOT_CHALLENGE: &str =
        "OneUptime challenges through CrowdSec only once its connection's Challenge with a captcha is on";
    /// Unsupported indicator kind.
    pub const NETWORKS_ONLY: &str =
        "OneUptime bans addresses, ranges and networks by their AS in CrowdSec, nothing else";
    /// Overlapping CrowdSec allowlist entry.
    pub const ALLOWLIST: &str = "CrowdSec's allowlist {{allowlist}} holds {{value}}";
}

/// Converts `"AS64500"` or `"64500"` into `"64500"` (`toCrowdSecAsValue`).
pub fn to_crowdsec_as_value(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let rest = match trimmed.get(..2) {
        Some(prefix) if prefix.eq_ignore_ascii_case("AS") => trimmed[2..].trim_start(),
        _ => trimmed,
    };
    if rest.is_empty() || rest.len() > 10 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num = rest.parse::<u64>().ok()?;
    (1..=4_294_967_295).contains(&num).then(|| num.to_string())
}

/// Converts `"64500"` back to `"AS64500"` (`fromCrowdSecAsValue`).
pub fn from_crowdsec_as_value(value: &str) -> Option<String> {
    to_crowdsec_as_value(value).map(|num| format!("AS{num}"))
}

/// Parses a Go duration string (`"3h57m38s"`, `"-1m2s"`, `"0s"`, `"1.5s"`) into milliseconds
/// (`parseGoDurationInMs`).
pub fn parse_go_duration_ms(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "0" {
        return Some(0.0);
    }
    let (sign, mut rest) = if let Some(r) = trimmed.strip_prefix('-') {
        (-1.0, r)
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (1.0, r)
    } else {
        (1.0, trimmed)
    };
    if rest.is_empty() {
        return None;
    }
    let mut total_ms = 0.0;
    while !rest.is_empty() {
        let digits_end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        if digits_end == 0 {
            return None;
        }
        let (num_str, unit_rest) = rest.split_at(digits_end);
        let num = num_str.parse::<f64>().ok()?;
        if !num.is_finite() {
            return None;
        }
        let (unit_len, unit_ms) = [
            ("ns", 1e-6),
            ("us", 1e-3),
            ("µs", 1e-3),
            ("ms", 1.0),
            ("s", 1_000.0),
            ("m", 60_000.0),
            ("h", 3_600_000.0),
        ]
        .iter()
        .find(|(u, _)| unit_rest.starts_with(u))
        .map(|(u, ms)| (u.len(), *ms))?;
        total_ms += num * unit_ms;
        rest = &unit_rest[unit_len..];
    }
    Some(sign * total_ms)
}

#[derive(Debug, Clone)]
struct CrowdSecAllowlist {
    name: String,
    values: Vec<String>,
}

#[derive(Debug, Clone)]
struct ReadAllowlist {
    name: String,
    blocks: Vec<NetworkAddressBlock>,
}

#[derive(Debug, Clone)]
struct HeldDecision {
    id: String,
    decision_type: String,
    scope: String,
    value: String,
    expires_at: Option<DateTime<Utc>>,
    meta: HashMap<String, Vec<String>>,
}

#[derive(Debug, Clone)]
struct DecisionRequest {
    scope: &'static str,
    value: String,
    decision_type: &'static str,
    duration_seconds: u64,
    message: String,
    meta: Vec<(&'static str, String)>,
}

struct BatchResult {
    count: usize,
    is_done: bool,
    error: Option<String>,
}

/// TLS options for CrowdSec LAPI.
#[derive(Clone, Default)]
pub struct CrowdSecTls {
    /// Optional custom CA PEM.
    pub ca_certificate: String,
    /// Optional mTLS client certificate PEM.
    pub client_certificate: String,
    /// Optional mTLS client private key PEM.
    pub client_key: String,
}

impl std::fmt::Debug for CrowdSecTls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CrowdSecTls")
            .field("has_ca_certificate", &!self.ca_certificate.is_empty())
            .field(
                "has_client_certificate",
                &!self.client_certificate.is_empty(),
            )
            .field("has_client_key", &!self.client_key.is_empty())
            .finish()
    }
}

impl CrowdSecTls {
    fn uses_client_certificate(&self) -> bool {
        !self.client_certificate.is_empty() && !self.client_key.is_empty()
    }

    fn to_tls_options(&self) -> TlsOptions {
        let mut tls = TlsOptions::default();
        if !self.ca_certificate.is_empty() {
            tls.ca_pems = Some(vec![self.ca_certificate.clone()]);
        }
        if self.uses_client_certificate() {
            tls.cert_pems = vec![self.client_certificate.clone()];
            tls.key_pems = vec![self.client_key.clone()];
        }
        tls
    }
}

/// Client for CrowdSec's Local API (LAPI).
pub struct CrowdSecLapiClient {
    base_url: String,
    machine_id: String,
    password: String,
    tls: CrowdSecTls,
    user_agent: String,
    transport: Arc<dyn ConnectorTransport>,
    token: Mutex<Option<String>>,
}

impl std::fmt::Debug for CrowdSecLapiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CrowdSecLapiClient")
            .field("base_url", &self.base_url)
            .field("machine_id", &self.machine_id)
            .finish_non_exhaustive()
    }
}

impl CrowdSecLapiClient {
    /// Creates a new LAPI client; else says what its settings lack.
    pub fn new(
        lapi_url: &str,
        machine_id: String,
        password: String,
        tls: CrowdSecTls,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, String> {
        let base_url = normalize_lapi_url(lapi_url)?;
        if !tls.uses_client_certificate() && (machine_id.is_empty() || password.is_empty()) {
            return Err("CrowdSec's Local API needs a machine to sign in as: a machine ID with its password, or a client certificate with its key.".to_string());
        }
        let version = env!("CARGO_PKG_VERSION");
        Ok(Self {
            base_url,
            machine_id,
            password,
            tls,
            user_agent: format!("OneUptime/{version}"),
            transport,
            token: Mutex::new(None),
        })
    }

    async fn raw_send(
        &self,
        step: &str,
        method: Method,
        path: &str,
        body: Option<String>,
        authenticated: bool,
    ) -> Result<(HttpResponse, Option<String>), DestinationError> {
        let tok = if authenticated {
            self.token.lock().await.clone()
        } else {
            None
        };
        let mut req = HttpRequest::new(method, format!("{}{path}", self.base_url), REQUEST_TIMEOUT)
            .header("User-Agent", self.user_agent.clone())
            .header("Accept", "application/json")
            .with_tls(self.tls.to_tls_options());
        if let Some(b) = body {
            req = req.json(b);
        }
        if let Some(ref t) = tok {
            req = req.header("Authorization", format!("Bearer {t}"));
        }
        let secrets = [
            self.password.as_str(),
            self.tls.client_key.as_str(),
            tok.as_deref().unwrap_or(""),
        ];
        let resp = send(self.transport.as_ref(), req, step, &secrets)
            .await
            .map_err(|e| DestinationError::plain(e.message()))?;
        Ok((resp, tok))
    }

    fn refused(
        &self,
        step: &str,
        response: &HttpResponse,
        tok: Option<&str>,
        hint: Option<&str>,
    ) -> DestinationError {
        let secrets = [
            self.password.as_str(),
            self.tls.client_key.as_str(),
            tok.unwrap_or(""),
        ];
        DestinationError::plain(failure(step, response, &secrets, hint).message())
    }

    async fn login(&self) -> Result<(), DestinationError> {
        let step = "CrowdSec Local API login";
        let body = if self.tls.uses_client_certificate() {
            json!({ "scenarios": [] })
        } else {
            json!({ "machine_id": self.machine_id, "password": self.password })
        };
        let (resp, _) = self
            .raw_send(
                step,
                Method::POST,
                "/v1/watchers/login",
                Some(body.to_string()),
                false,
            )
            .await?;
        if !resp.is_success() {
            return Err(self.refused(step, &resp, None, None));
        }
        let parsed: Value = serde_json::from_str(&resp.body_text).unwrap_or(Value::Null);
        let token = parsed
            .get("token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DestinationError::plain(format!(
                    "{step} returned no token. A proxy in front of LAPI may be answering in its place."
                ))
            })?
            .to_string();
        *self.token.lock().await = Some(token);
        Ok(())
    }

    async fn send_authenticated(
        &self,
        step: &str,
        method: Method,
        path: &str,
        body: Option<String>,
    ) -> Result<(HttpResponse, Option<String>), DestinationError> {
        if self.token.lock().await.is_none() {
            self.login().await?;
        }
        let (resp, tok) = self
            .raw_send(step, method.clone(), path, body.clone(), true)
            .await?;
        if resp.status != 401 {
            return Ok((resp, tok));
        }
        *self.token.lock().await = None;
        self.login().await?;
        self.raw_send(step, method, path, body, true).await
    }

    async fn read_allowlists(&self) -> Result<Vec<CrowdSecAllowlist>, DestinationError> {
        let step = "CrowdSec Local API allowlists read";
        let (resp, tok) = self
            .send_authenticated(step, Method::GET, "/v1/allowlists?with_content=true", None)
            .await?;
        if matches!(resp.status, 404 | 405) {
            return Ok(Vec::new());
        }
        if !resp.is_success() {
            return Err(self.refused(step, &resp, tok.as_deref(), None));
        }
        let parsed: Value = serde_json::from_str(&resp.body_text).unwrap_or(Value::Null);
        let mut lists = Vec::new();
        if let Some(arr) = parsed.as_array() {
            for item in arr {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let name = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let values: Vec<String> = obj
                    .get("items")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|e| e.get("value").and_then(Value::as_str))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                lists.push(CrowdSecAllowlist { name, values });
            }
        }
        Ok(lists)
    }

    async fn list_own_decisions(
        &self,
        connection_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<HeldDecision>, DestinationError> {
        let step = "CrowdSec Local API alerts read";
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("scenario", CROWDSEC_ONEUPTIME_SCENARIO)
            .append_pair("origin", CROWDSEC_ONEUPTIME_ORIGIN)
            .append_pair("has_active_decision", "true")
            .append_pair("limit", "0")
            .finish();
        let (resp, tok) = self
            .send_authenticated(step, Method::GET, &format!("/v1/alerts?{query}"), None)
            .await?;
        if !resp.is_success() {
            return Err(self.refused(step, &resp, tok.as_deref(), None));
        }
        let parsed: Value = serde_json::from_str(&resp.body_text).unwrap_or(Value::Null);
        if !parsed.is_null() && !parsed.is_array() {
            return Err(DestinationError::plain(format!(
                "{step} returned something other than a list of alerts."
            )));
        }
        let mut held = Vec::new();
        for alert in parsed.as_array().into_iter().flatten() {
            let Some(alert_obj) = alert.as_object() else {
                continue;
            };
            let meta = read_alert_meta(alert_obj.get("meta"));
            let conns = meta.get(CROWDSEC_META_CONNECTION);
            if !conns.is_some_and(|v| v.iter().any(|c| c == connection_id)) {
                continue;
            }
            for dec in alert_obj
                .get("decisions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(d) = dec.as_object() else {
                    continue;
                };
                let scenario = d.get("scenario").and_then(Value::as_str).unwrap_or("");
                let origin = d.get("origin").and_then(Value::as_str).unwrap_or("");
                if scenario != CROWDSEC_ONEUPTIME_SCENARIO || origin != CROWDSEC_ONEUPTIME_ORIGIN {
                    continue;
                }
                let duration = d.get("duration").and_then(Value::as_str).unwrap_or("");
                let left_ms = parse_go_duration_ms(duration);
                if left_ms.is_some_and(|ms| ms <= 0.0) {
                    continue;
                }
                let id = match d.get("id") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => String::new(),
                };
                let expires_at =
                    left_ms.map(|ms| now + ChronoDuration::milliseconds(ms.round() as i64));
                held.push(HeldDecision {
                    id,
                    decision_type: d
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    scope: d
                        .get("scope")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    value: d
                        .get("value")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    expires_at,
                    meta: meta.clone(),
                });
            }
        }
        Ok(held)
    }

    async fn add_decisions(
        &self,
        decisions: &[DecisionRequest],
        now: DateTime<Utc>,
    ) -> Vec<BatchResult> {
        let at = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let mut results = Vec::new();
        for batch in decisions.chunks(CROWDSEC_DECISIONS_PER_REQUEST) {
            let alerts: Vec<Value> = batch.iter().map(|d| decision_to_alert(d, &at)).collect();
            let step = "CrowdSec Local API decision";
            match self
                .send_authenticated(
                    step,
                    Method::POST,
                    "/v1/alerts",
                    Some(json!(alerts).to_string()),
                )
                .await
            {
                Ok((resp, tok)) => {
                    if resp.is_success() {
                        results.push(BatchResult {
                            count: batch.len(),
                            is_done: true,
                            error: None,
                        });
                    } else {
                        results.push(BatchResult {
                            count: batch.len(),
                            is_done: false,
                            error: Some(self.refused(step, &resp, tok.as_deref(), None).message),
                        });
                    }
                }
                Err(err) => {
                    results.push(BatchResult {
                        count: batch.len(),
                        is_done: false,
                        error: Some(err.message),
                    });
                }
            }
        }
        results
    }

    async fn delete_decision(&self, id: &str) -> Result<(), DestinationError> {
        let step = "CrowdSec Local API decision delete";
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(DestinationError::plain(format!(
                "{step}: OneUptime does not know which CrowdSec decision holds it."
            )));
        }
        let (resp, tok) = self
            .send_authenticated(step, Method::DELETE, &format!("/v1/decisions/{id}"), None)
            .await?;
        if resp.is_success() {
            return Ok(());
        }
        let msg = read_error_message(&resp).to_lowercase();
        if matches!(resp.status, 404 | 500)
            && (msg.contains("doesn't exist")
                || msg.contains("doesnt exist")
                || msg.contains("not found"))
        {
            return Ok(());
        }
        Err(self.refused(step, &resp, tok.as_deref(), None))
    }
}

fn read_error_message(resp: &HttpResponse) -> String {
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&resp.body_text) {
        if let Some(msg) = map.get("message").and_then(Value::as_str) {
            return msg.to_string();
        }
    }
    resp.body_text.clone()
}

fn read_alert_meta(raw: Option<&Value>) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for entry in raw.and_then(Value::as_array).into_iter().flatten() {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let key = obj.get("key").and_then(Value::as_str).unwrap_or("");
        let val = obj.get("value").and_then(Value::as_str).unwrap_or("");
        if !key.is_empty() {
            map.entry(key.to_string())
                .or_default()
                .push(val.to_string());
        }
    }
    map
}

fn decision_to_alert(decision: &DecisionRequest, at: &str) -> Value {
    let source = match decision.scope {
        "Range" => json!({
            "scope": "Range",
            "value": decision.value,
            "range": decision.value,
        }),
        "AS" => json!({
            "scope": "AS",
            "value": decision.value,
            "as_number": decision.value,
        }),
        _ => json!({
            "scope": "Ip",
            "value": decision.value,
            "ip": decision.value,
        }),
    };
    let meta: Vec<Value> = decision
        .meta
        .iter()
        .map(|(k, v)| json!({ "key": k, "value": v }))
        .collect();
    json!({
        "scenario": CROWDSEC_ONEUPTIME_SCENARIO,
        "scenario_hash": "",
        "scenario_version": "",
        "message": decision.message,
        "events_count": 1,
        "events": [],
        "start_at": at,
        "stop_at": at,
        "capacity": 0,
        "leakspeed": "0",
        "simulated": false,
        "remediation": true,
        "kind": CROWDSEC_ONEUPTIME_ALERT_KIND,
        "source": source,
        "decisions": [{
            "duration": format!("{}s", decision.duration_seconds.max(1)),
            "origin": CROWDSEC_ONEUPTIME_ORIGIN,
            "scenario": CROWDSEC_ONEUPTIME_SCENARIO,
            "scope": decision.scope,
            "type": decision.decision_type,
            "value": decision.value,
        }],
        "meta": meta,
    })
}

fn read_decision_value(scope: &str, value: &str) -> Option<String> {
    match scope.to_lowercase().as_str() {
        "as" => from_crowdsec_as_value(value),
        "ip" | "range" => Some(value_key(value)),
        _ => None,
    }
}

fn read_decision_action(decision_type: &str) -> String {
    match decision_type.to_lowercase().as_str() {
        CROWDSEC_DECISION_BAN => Action::Block.as_str().to_string(),
        CROWDSEC_DECISION_CAPTCHA => Action::Challenge.as_str().to_string(),
        _ => decision_type.to_string(),
    }
}

/// Reconciler destination for CrowdSec LAPI (`CrowdSecBlockDestination`).
pub struct CrowdSecDestination {
    key: String,
    name: String,
    connection_id: Uuid,
    can_challenge: bool,
    client: CrowdSecLapiClient,
    allowlists: parking_lot::Mutex<Vec<ReadAllowlist>>,
    now: DateTime<Utc>,
}

impl std::fmt::Debug for CrowdSecDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CrowdSecDestination")
            .field("key", &self.key)
            .field("name", &self.name)
            .field("can_challenge", &self.can_challenge)
            .finish_non_exhaustive()
    }
}

impl CrowdSecDestination {
    /// Creates a new CrowdSec destination.
    pub fn new(
        connection_id: Uuid,
        name: String,
        can_challenge: bool,
        client: CrowdSecLapiClient,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            key: format!("CrowdSec:{connection_id}"),
            name,
            connection_id,
            can_challenge,
            client,
            allowlists: parking_lot::Mutex::new(Vec::new()),
            now,
        }
    }

    fn held_end(&self, decision: &HeldDecision) -> Option<DateTime<Utc>> {
        let ends = decision
            .meta
            .get(CROWDSEC_META_ENDS)
            .and_then(|v| v.first())
            .map(String::as_str)
            .unwrap_or("");
        if ends != CROWDSEC_ENDS_WHEN_LIFTED {
            return decision.expires_at;
        }
        if let Some(exp) = decision.expires_at {
            if exp.timestamp_millis() - self.now.timestamp_millis()
                <= CROWDSEC_RENEW_WHEN_LEFT_IN_MS
            {
                return Some(exp);
            }
        }
        None
    }

    fn to_decision(&self, entry: &BlockEntry) -> DecisionRequest {
        let lasts_ms = match entry.expires_at {
            Some(exp) => exp.timestamp_millis() - self.now.timestamp_millis(),
            None => CROWDSEC_UNTIL_LIFTED_IN_MS,
        };
        let duration_seconds = ((lasts_ms as f64 / 1000.0).ceil().max(1.0)) as u64;
        let is_network = entry.indicator_type == IndicatorType::Asn;
        let scope = if is_network {
            "AS"
        } else if entry.indicator_type == IndicatorType::IpRange {
            "Range"
        } else {
            "Ip"
        };
        let value = if is_network {
            to_crowdsec_as_value(&entry.value).unwrap_or_else(|| entry.value.clone())
        } else {
            entry.value.clone()
        };
        let decision_type = if entry.action == Action::Challenge {
            CROWDSEC_DECISION_CAPTCHA
        } else {
            CROWDSEC_DECISION_BAN
        };
        let ends_meta = match entry.expires_at {
            Some(exp) => exp.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            None => CROWDSEC_ENDS_WHEN_LIFTED.to_string(),
        };
        DecisionRequest {
            scope,
            value,
            decision_type,
            duration_seconds,
            message: entry.comment.clone(),
            meta: vec![
                (CROWDSEC_META_CONNECTION, self.connection_id.to_string()),
                (CROWDSEC_META_BLOCK, entry.security_block_id.to_string()),
                (CROWDSEC_META_ENDS, ends_meta),
            ],
        }
    }
}

fn not_supported_reason(reason: SecurityBlockReason) -> SupportVerdict {
    SupportVerdict::Unsupported {
        reason: reason.fill_english(),
        reason_sentence: Some(reason),
    }
}

#[async_trait]
impl DestinationAdapter for CrowdSecDestination {
    fn key(&self) -> &str {
        &self.key
    }

    fn provider(&self) -> &'static str {
        provider_name::CROWDSEC
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn connection_id(&self) -> Option<Uuid> {
        Some(self.connection_id)
    }

    fn can_challenge(&self) -> bool {
        self.can_challenge
    }

    fn supports_move_ends(&self) -> bool {
        true
    }

    async fn prepare(&self) -> Result<(), DestinationError> {
        self.client.login().await?;
        let lists = self.client.read_allowlists().await?;
        let parsed: Vec<ReadAllowlist> = lists
            .into_iter()
            .map(|l| ReadAllowlist {
                name: l.name,
                blocks: l.values.iter().filter_map(|v| parse_block(v)).collect(),
            })
            .collect();
        *self.allowlists.lock() = parsed;
        Ok(())
    }

    fn supports(
        &self,
        indicator_type: IndicatorType,
        action: Action,
        value: &str,
    ) -> SupportVerdict {
        let is_network = indicator_type == IndicatorType::Asn;
        if !is_network
            && !matches!(
                indicator_type,
                IndicatorType::IpAddress | IndicatorType::IpRange
            )
        {
            return not_supported_reason(SecurityBlockReason::plain(
                crowdsec_reasons::NETWORKS_ONLY,
            ));
        }

        if action == Action::Challenge {
            if !self.can_challenge {
                return not_supported_reason(SecurityBlockReason::plain(
                    crowdsec_reasons::CANNOT_CHALLENGE,
                ));
            }
        } else if action != Action::Block {
            return not_supported_reason(SecurityBlockReason::plain(
                crowdsec_reasons::NETWORKS_ONLY,
            ));
        }

        if is_network {
            return if to_crowdsec_as_value(value).is_some() {
                SupportVerdict::Supported
            } else {
                not_supported_reason(SecurityBlockReason::plain(crowdsec_reasons::NETWORKS_ONLY))
            };
        }

        let Some(block) = parse_block(value) else {
            return not_supported_reason(SecurityBlockReason::plain(
                crowdsec_reasons::NETWORKS_ONLY,
            ));
        };

        let allowlists = self.allowlists.lock();
        for al in allowlists.iter() {
            if al.blocks.iter().any(|allowed| overlaps(allowed, &block)) {
                let al_name = if al.name.is_empty() {
                    "(unnamed)"
                } else {
                    al.name.as_str()
                };
                return not_supported_reason(SecurityBlockReason::with_values(
                    crowdsec_reasons::ALLOWLIST,
                    [("allowlist", al_name), ("value", value)],
                ));
            }
        }

        SupportVerdict::Supported
    }

    async fn capacity(&self) -> Result<DestinationCapacity, DestinationError> {
        Ok(DestinationCapacity {
            limit: None,
            full_reason: None,
            full_sentence: None,
        })
    }

    async fn read_back(&self) -> Result<Vec<HeldItem>, DestinationError> {
        let decisions = self
            .client
            .list_own_decisions(&self.connection_id.to_string(), self.now)
            .await?;
        Ok(decisions
            .into_iter()
            .map(|d| {
                let value =
                    read_decision_value(&d.scope, &d.value).unwrap_or_else(|| d.value.clone());
                let action = read_decision_action(&d.decision_type);
                let held_end = self.held_end(&d);
                HeldItem {
                    value,
                    action,
                    provider_ref: Some(d.id),
                    confirmed_at: None,
                    is_propagating: false,
                    expires_at: Some(held_end),
                    not_in_force_reason: None,
                    not_in_force_sentence: None,
                }
            })
            .collect())
    }

    async fn apply(&self, entries: &[BlockEntry]) -> Result<Vec<WriteResult>, DestinationError> {
        let reqs: Vec<DecisionRequest> = entries.iter().map(|e| self.to_decision(e)).collect();
        let batches = self.client.add_decisions(&reqs, self.now).await;
        let mut results = Vec::with_capacity(entries.len());
        let mut idx = 0usize;
        for batch in batches {
            for _ in 0..batch.count {
                if let Some(entry) = entries.get(idx) {
                    results.push(WriteResult {
                        value: entry.value.clone(),
                        action: entry.action.as_str().to_string(),
                        is_done: batch.is_done,
                        provider_ref: None,
                        error: (!batch.is_done).then(|| {
                            batch
                                .error
                                .clone()
                                .unwrap_or_else(|| "CrowdSec refused it".to_string())
                        }),
                        error_sentence: None,
                    });
                }
                idx += 1;
            }
        }
        Ok(results)
    }

    async fn remove(&self, items: &[HeldItem]) -> Result<Vec<WriteResult>, DestinationError> {
        let mut results = Vec::with_capacity(items.len());
        for item in items {
            let id = item.provider_ref.as_deref().unwrap_or("");
            match self.client.delete_decision(id).await {
                Ok(()) => results.push(WriteResult {
                    value: item.value.clone(),
                    action: item.action.clone(),
                    is_done: true,
                    provider_ref: None,
                    error: None,
                    error_sentence: None,
                }),
                Err(err) => results.push(WriteResult {
                    value: item.value.clone(),
                    action: item.action.clone(),
                    is_done: false,
                    provider_ref: None,
                    error: Some(err.message),
                    error_sentence: None,
                }),
            }
        }
        Ok(results)
    }

    async fn move_ends(&self, moves: &[EndMove]) -> Result<Vec<WriteResult>, DestinationError> {
        // Add new decisions first, then remove old decisions so there is never an unbanned gap.
        let entries: Vec<BlockEntry> = moves.iter().map(|m| m.entry.clone()).collect();
        let applied = self.apply(&entries).await?;
        let replaced: Vec<HeldItem> = moves
            .iter()
            .enumerate()
            .filter(|(idx, _)| applied.get(*idx).is_some_and(|r| r.is_done))
            .map(|(_, m)| m.item.clone())
            .collect();
        if !replaced.is_empty() {
            let _ = self.remove(&replaced).await?;
        }
        Ok(applied)
    }
}

/// Lists all CrowdSec LAPI destinations with `config.blockIndicators == true` for `project_id`.
pub async fn find_crowdsec_destinations(
    pool: &PgPool,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    transport: &Arc<dyn ConnectorTransport>,
    now: DateTime<Utc>,
) -> Result<Vec<Box<dyn DestinationAdapter>>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "config", "secrets"
           FROM "SecurityEventConnection"
           WHERE "projectId" = $1 AND "provider" = 'crowdsec'
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 10000"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load CrowdSec connections: {e}"))?;

    let enabled: Vec<_> = rows
        .into_iter()
        .filter(|r| {
            r.try_get::<Option<Value>, _>("config")
                .ok()
                .flatten()
                .and_then(|c| c.get("blockIndicators").and_then(Value::as_bool))
                == Some(true)
        })
        .collect();

    let count = enabled.len();
    let mut out: Vec<Box<dyn DestinationAdapter>> = Vec::with_capacity(count);
    for row in enabled {
        let conn_id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let conn_name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default()
            .trim()
            .to_string();
        let config: Value = row
            .try_get::<Option<Value>, _>("config")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let secrets = decrypt_secrets_json(
            row.try_get::<Option<String>, _>("secrets")
                .ok()
                .flatten()
                .as_deref(),
            encryption_secret,
            previous_encryption_secret,
        );
        let cfg_str = |k: &str| {
            config
                .get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        };
        let sec_str = |k: &str| {
            secrets
                .get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        };

        let lapi_url = cfg_str("lapiUrl");
        let machine_id = cfg_str("machineId");
        let password = sec_str("password");
        let tls = CrowdSecTls {
            ca_certificate: sec_str("caCertificate"),
            client_certificate: sec_str("clientCertificate"),
            client_key: sec_str("clientKey"),
        };

        let client =
            CrowdSecLapiClient::new(&lapi_url, machine_id, password, tls, Arc::clone(transport));
        let can_challenge =
            config.get("challengeWithCaptcha").and_then(Value::as_bool) == Some(true);
        let display = if count > 1 && !conn_name.is_empty() {
            format!("CrowdSec ({conn_name})")
        } else {
            "CrowdSec".to_string()
        };
        out.push(match client {
            Ok(client) => Box::new(CrowdSecDestination::new(
                conn_id,
                display,
                can_challenge,
                client,
                now,
            )),
            Err(why) => Box::new(UnusableDestination::new(
                provider_name::CROWDSEC,
                conn_id,
                display,
                why,
            )),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security_connectors::transport::TransportError;
    use std::collections::BTreeMap;

    #[derive(Debug)]
    struct FixedTransport {
        delete_status: u16,
        delete_body: String,
    }

    #[async_trait]
    impl ConnectorTransport for FixedTransport {
        async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
            if request.url.ends_with("/v1/watchers/login") {
                return Ok(HttpResponse::new(
                    200,
                    json!({ "token": "jwt-tok", "expire": "2099-01-01T00:00:00Z" }).to_string(),
                    BTreeMap::new(),
                ));
            }
            Ok(HttpResponse::new(
                self.delete_status,
                self.delete_body.clone(),
                BTreeMap::new(),
            ))
        }
    }

    #[test]
    fn parses_crowdsec_go_durations_and_asns() {
        assert_eq!(parse_go_duration_ms("3h57m38s"), Some(14_258_000.0));
        assert_eq!(parse_go_duration_ms("-1m2s"), Some(-62_000.0));
        assert_eq!(parse_go_duration_ms("0s"), Some(0.0));
        assert_eq!(to_crowdsec_as_value("AS64500"), Some("64500".to_string()));
        assert_eq!(from_crowdsec_as_value("64500"), Some("AS64500".to_string()));
    }

    #[tokio::test]
    async fn crowdsec_delete_decision_and_error_message_handle_missing_and_invalid_ids() {
        let tls = CrowdSecTls {
            ca_certificate: "CA-PEM".to_string(),
            client_certificate: String::new(),
            client_key: "PRIVATE-KEY".to_string(),
        };
        let debug = format!("{tls:?}");
        assert!(!debug.contains("PRIVATE-KEY"), "{debug}");

        let json_resp = HttpResponse::new(
            404,
            json!({ "message": "decision doesn't exist" }).to_string(),
            BTreeMap::new(),
        );
        assert_eq!(read_error_message(&json_resp), "decision doesn't exist");
        let plain_resp = HttpResponse::new(500, "plain error", BTreeMap::new());
        assert_eq!(read_error_message(&plain_resp), "plain error");

        let mk_client = |status: u16, body: &str| {
            CrowdSecLapiClient::new(
                "https://lapi.example.com",
                "machine-1".to_string(),
                "pass-1".to_string(),
                CrowdSecTls::default(),
                Arc::new(FixedTransport {
                    delete_status: status,
                    delete_body: body.to_string(),
                }),
            )
        };

        // Invalid / non-numeric ID refused before network call.
        if let Ok(client) = mk_client(200, "{}") {
            assert!(client.delete_decision("").await.is_err());
            assert!(client.delete_decision("abc-1").await.is_err());
            assert!(client.delete_decision("42").await.is_ok());
        } else {
            assert!(mk_client(200, "{}").is_ok());
        }

        // 404 or 500 with "doesn't exist" / "not found" is treated as already gone (Ok).
        if let Ok(client) = mk_client(404, r#"{"message":"decision doesn't exist"}"#) {
            assert!(client.delete_decision("99").await.is_ok());
        }
        if let Ok(client) = mk_client(500, "item not found") {
            assert!(client.delete_decision("99").await.is_ok());
        }
        // Other 500 errors propagate as refused.
        if let Ok(client) = mk_client(500, r#"{"message":"database locked"}"#) {
            let err = client.delete_decision("99").await;
            assert!(err.is_err());
        }
    }
}
