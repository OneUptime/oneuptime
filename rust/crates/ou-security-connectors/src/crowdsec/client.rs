//! CrowdSec's Local API (LAPI) as one of its machines asks it (`CrowdSecLapiClient.ts`): whether
//! it is there, the sign-in, its allowlists and OneUptime's own decisions. Nothing is written.
//!
//! - A machine signs in with its ID and password, or with a TLS client certificate, for a token of
//!   an hour. LAPI takes a sign-in only from a `User-Agent` of one name and one version: any other
//!   is refused as if the password were wrong.
//! - Over https LAPI's certificate is checked as every request's is or, given the organization's
//!   own CA certificate, against that CA alone. Nothing skips the check.

use super::certificates::why_refused;
use super::certificates::Certificates;
use crate::redaction::{redact_text, scrub};
use crate::response_http::{failure, REQUEST_TIMEOUT};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::ConnectorError;
use http::Method;
use ou_security::log_parsers::helpers::read_string;
use ou_security::log_parsers::js::{js_string_to_number, js_trim};
use ou_security::log_parsers::json::{JsObject, JsValue};
use ou_security::log_parsers::NetworkAddressBlock;
use parking_lot::Mutex;
use serde_json::json;
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use url::Url;

/// What OneUptime's own decisions are made under: the scenario of its blocklist, by a person's
/// hand as CrowdSec sees it.
const OWN_SCENARIO: &str = "oneuptime/blocklist";
const OWN_ORIGIN: &str = "cscli";
/// The mark of the connection that made one.
const CONNECTION_MARK: &str = "oneuptime_connection";

/// Scope of a CrowdSec decision queried or lifted (`CrowdSecScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrowdSecScope {
    /// A single address (`Ip`).
    Ip,
    /// A CIDR range (`Range`).
    Range,
}

impl CrowdSecScope {
    /// As CrowdSec names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ip => "Ip",
            Self::Range => "Range",
        }
    }
}

/// One active decision LAPI returned (`CrowdSecHeldDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldDecision {
    /// LAPI's decision id.
    pub id: String,
    /// Its parent alert's id.
    pub alert_id: String,
    /// `ban`, `captcha`, or a custom type.
    pub decision_type: String,
    /// `Ip`, `Range`, etc.
    pub scope: String,
    /// The address or range.
    pub value: String,
    /// Who made it (`crowdsec`, `cscli`, `CAPI`, ...).
    pub origin: String,
    /// Scenario name.
    pub scenario: String,
    /// Time left as LAPI wrote it (`3h57m38s`).
    pub duration: String,
}

/// The `User-Agent` LAPI expects (`getCrowdSecUserAgent`): one name and one version.
pub fn crowdsec_user_agent() -> String {
    format!("OneUptime/{}", env!("CARGO_PKG_VERSION"))
}

/// Parses a Go duration string (`3h57m38s`, `-1m2s`) into milliseconds (`parseGoDurationInMs`),
/// or `None` when it is not a Go duration.
pub fn parse_go_duration_ms(duration: &str) -> Option<f64> {
    seconds_left(duration).map(|seconds| seconds * 1000.0)
}

/// Whether `id` is a LAPI decision id (`^\d+$`).
fn is_decision_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
}

/// Whether LAPI's response message says the decision is already gone (`GONE_DECISION_PATTERN`).
fn is_gone_decision_message(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("doesn't exist") || lower.contains("doesnt exist") || lower.contains("not found")
}

/// Reads LAPI's `message` field, or the raw body text (`readMessage`).
fn read_lapi_message(response: &HttpResponse) -> String {
    match response
        .json_object()
        .map(|body| read_string(body, "message"))
    {
        Some(message) if !message.is_empty() => message,
        _ => response.body_text.clone(),
    }
}

/// Reads a JSON scalar field as a trimmed string (handles numeric IDs as well as strings).
fn read_id_string(object: &JsObject, key: &str) -> String {
    match object.get(key) {
        Some(JsValue::String(text)) => text.clone(),
        Some(JsValue::Number(number)) => {
            if number.fract() == 0.0 && number.is_finite() {
                format!("{:.0}", number)
            } else {
                number.to_string()
            }
        }
        _ => String::new(),
    }
}

/// Where LAPI is and the machine OneUptime signs in as.
#[derive(Clone)]
pub(super) struct Lapi {
    /// Its address, without the API's version.
    pub url: String,
    /// A machine with a password; empty for one with a certificate.
    pub machine_id: String,
    pub password: String,
    pub certificates: Certificates,
}

impl fmt::Debug for Lapi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Lapi")
            .field("url", &self.url)
            .field("machine_id", &self.machine_id)
            .finish_non_exhaustive()
    }
}

/// A request that failed, and whether a certificate was why: LAPI was then reached.
#[derive(Debug)]
pub(super) struct Failure {
    pub error: ConnectorError,
    pub is_certificate: bool,
}

impl From<ConnectorError> for Failure {
    fn from(error: ConnectorError) -> Self {
        Self {
            error,
            is_certificate: false,
        }
    }
}

#[derive(Debug)]
pub(super) struct LapiClient {
    lapi: Lapi,
    transport: Arc<dyn ConnectorTransport>,
    user_agent: String,
    session: Mutex<Session>,
}

#[derive(Default)]
struct Session {
    token: String,
    /// The machine the token says it was handed to: only its word names a machine with a
    /// certificate.
    machine: String,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("machine", &self.machine)
            .finish_non_exhaustive()
    }
}

/// What to do about a sign-in LAPI refused with `said`.
fn sign_in_hint(said: &str, with_certificate: bool) -> &'static str {
    let said = said.to_lowercase();
    let hints: &[(&str, &str)] = if with_certificate {
        &[
            ("doesn't match expected ou", "LAPI lets a machine sign in with a certificate only from an OU in api.server.tls.agents_allowed_ou of its config.yaml (agent-ou unless you changed it). Make the certificate with one of those OUs, or add its OU there."),
            ("attempted to auth with tls cert", "A machine that signs in with a password already has the ID this certificate signs in as. Delete it on the CrowdSec host with `sudo cscli machines delete <machine ID>`, and the certificate's machine is made at its first sign-in."),
            ("machine_id in body is required", "LAPI did not ask for the client certificate, so it signed in with no machine. Turn on TLS client authentication: set api.server.tls.ca_cert_path in CrowdSec's config.yaml to the CA that signs your machines' certificates."),
            ("revoked", "The client certificate is revoked. Make a new one for OneUptime, signed by the CA LAPI trusts."),
            ("", "Check that the client certificate is signed by the CA in api.server.tls.ca_cert_path of CrowdSec's config.yaml, and has not expired."),
        ]
    } else {
        &[
            ("not validated", "Validate the machine on the CrowdSec host with `sudo cscli machines validate <machine ID>`."),
            ("not found", "LAPI has no machine of that ID. Add one on the CrowdSec host with `sudo cscli machines add oneuptime --auto -f -`."),
            ("configured to use", "The machine signs in with a TLS certificate, not a password. Give the connection its client certificate and key in place of the password, or add a machine that signs in with a password: `sudo cscli machines add oneuptime --auto -f -`."),
            ("", "Check the machine ID and password. `sudo cscli machines list` shows the machine; give it a new password with `sudo cscli machines add <machine ID> --force --auto -f -`."),
        ]
    };
    hints
        .iter()
        .find(|(words, _)| said.contains(words))
        .map_or("", |(_, hint)| hint)
}

/// The machine a LAPI token names (its `id` claim): read for what to say and trusted for nothing.
fn machine_of(token: &str) -> Option<String> {
    use base64::Engine;
    let payload = token.split('.').nth(1)?;
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let claims = ou_security::log_parsers::json::parse(std::str::from_utf8(&claims).ok()?)?;
    let machine = claims.as_object()?.get("id")?.as_str()?;
    Some(js_trim(machine).chars().take(255).collect())
        .filter(|machine: &String| !machine.is_empty())
}

/// How much of a decision is left, as LAPI writes it (`3h57m38s`, `-1m2s`), in seconds; `None` for
/// what is no duration.
pub(super) fn seconds_left(duration: &str) -> Option<f64> {
    let text = js_trim(duration);
    let (sign, mut rest) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('+').unwrap_or(text)),
    };
    if rest.is_empty() {
        return None;
    }
    if rest == "0" {
        return Some(0.0);
    }
    let mut total = 0.0;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let (number, unit) = rest.split_at(digits);
        let (length, seconds) = [
            ("ns", 1e-9),
            ("us", 1e-6),
            ("µs", 1e-6),
            ("ms", 1e-3),
            ("s", 1.0),
            ("m", 60.0),
            ("h", 3600.0),
        ]
        .iter()
        .find(|(name, _)| unit.starts_with(name))
        .map(|(name, seconds)| (name.len(), *seconds))?;
        let number = js_string_to_number(number);
        if !number.is_finite() || digits == 0 {
            return None;
        }
        total += number * seconds;
        rest = &unit[length..];
    }
    Some(sign * total)
}

impl LapiClient {
    pub(super) fn new(lapi: Lapi, transport: Arc<dyn ConnectorTransport>) -> Self {
        // The server's own User-Agent, "OneUptime/1.2 (+https://...)", is more than LAPI takes.
        Self {
            lapi,
            transport,
            user_agent: crowdsec_user_agent(),
            session: Mutex::new(Session::default()),
        }
    }

    /// The machine the sign-in was taken as.
    pub(super) fn machine(&self) -> String {
        match self.session.lock().machine.as_str() {
            "" => self.lapi.machine_id.clone(),
            machine => machine.to_owned(),
        }
    }

    fn secrets(&self) -> [String; 3] {
        [
            self.lapi.password.clone(),
            self.session.lock().token.clone(),
            self.lapi.certificates.client_key().to_owned(),
        ]
    }

    async fn ask(
        &self,
        step: &str,
        method: Method,
        path: &str,
        body: Option<String>,
    ) -> Result<HttpResponse, Failure> {
        let mut request =
            HttpRequest::new(method, format!("{}{path}", self.lapi.url), REQUEST_TIMEOUT)
                .header("User-Agent", self.user_agent.clone())
                .header("Accept", "application/json")
                .with_tls(self.lapi.certificates.to_tls());
        if let Some(body) = body {
            request = request.json(body);
        }
        let token = self.session.lock().token.clone();
        if !token.is_empty() {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        self.transport.send(request).await.map_err(|failed| {
            let host = Url::parse(&self.lapi.url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_default();
            let refused = failed
                .code()
                .and_then(|code| why_refused(code, &host, &self.lapi.certificates));
            if let Some(why) = refused {
                return Failure {
                    error: ConnectorError::new(format!("{step} could not be completed. {why}")),
                    is_certificate: true,
                };
            }
            let secrets = self.secrets();
            let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
            let why = scrub(&redact_text(&failed.to_string()), &secrets);
            ConnectorError::new(format!("{step} could not be completed: {why}")).into()
        })
    }

    fn refused(&self, step: &str, response: &HttpResponse, hint: Option<&str>) -> ConnectorError {
        let secrets = self.secrets();
        let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
        failure(step, response, &secrets, hint)
    }

    /// Whether LAPI answers at all: its health needs no sign-in.
    pub(super) async fn check_health(&self) -> Result<(), Failure> {
        let step = "CrowdSec Local API health check";
        let response = self.ask(step, Method::GET, "/health", None).await?;
        if response.is_success() {
            Ok(())
        } else {
            Err(self.refused(step, &response, None).into())
        }
    }

    pub(super) async fn sign_in(&self) -> Result<(), ConnectorError> {
        let step = "CrowdSec Local API login";
        *self.session.lock() = Session::default();
        let with_certificate = self.lapi.certificates.signs_in();
        // LAPI knows a machine by its certificate, and refuses such a sign-in without the
        // scenarios it runs.
        let body = if with_certificate {
            json!({ "scenarios": [] })
        } else {
            json!({ "machine_id": self.lapi.machine_id, "password": self.lapi.password })
        };
        let response = self
            .ask(
                step,
                Method::POST,
                "/v1/watchers/login",
                Some(body.to_string()),
            )
            .await
            .map_err(|failure| failure.error)?;
        let answered = response.json_object();
        if !response.is_success() {
            let said = match answered.map(|body| read_string(body, "message")) {
                Some(message) if !message.is_empty() => message,
                _ => response.body_text.clone(),
            };
            let hint = sign_in_hint(&said, with_certificate);
            return Err(self.refused(step, &response, Some(hint)));
        }
        let token = answered
            .map(|body| read_string(body, "token"))
            .unwrap_or_default();
        if token.is_empty() {
            return Err(ConnectorError::new(format!(
                "{step} returned no token. A proxy in front of LAPI may be answering in its place."
            )));
        }
        *self.session.lock() = Session {
            machine: machine_of(&token).unwrap_or_default(),
            token,
        };
        Ok(())
    }

    /// Asks as the machine: signed in, and once more when the token lapsed.
    async fn ask_as_machine(&self, step: &str, path: &str) -> Result<HttpResponse, ConnectorError> {
        self.ask_as_machine_method(step, Method::GET, path, None)
            .await
    }

    async fn ask_as_machine_method(
        &self,
        step: &str,
        method: Method,
        path: &str,
        body: Option<String>,
    ) -> Result<HttpResponse, ConnectorError> {
        if self.session.lock().token.is_empty() {
            self.sign_in().await?;
        }
        let response = self
            .ask(step, method.clone(), path, body.clone())
            .await
            .map_err(|failure| failure.error)?;
        if response.status != 401 {
            return Ok(response);
        }
        self.sign_in().await?;
        self.ask(step, method, path, body)
            .await
            .map_err(|failure| failure.error)
    }

    async fn read_alerts(&self, step: &str, query: &str) -> Result<Vec<JsObject>, ConnectorError> {
        let response = self
            .ask_as_machine(step, &format!("/v1/alerts?{query}"))
            .await?;
        if !response.is_success() {
            return Err(self.refused(step, &response, None));
        }
        if !matches!(
            response.body_json,
            None | Some(JsValue::Null | JsValue::Array(_))
        ) {
            return Err(ConnectorError::new(format!(
                "{step} returned something other than a list of alerts."
            )));
        }
        Ok(objects(response.body_json.as_ref())
            .into_iter()
            .cloned()
            .collect())
    }

    /// How many allowlists CrowdSec has and how many addresses and ranges they hold. A LAPI older
    /// than 1.6.8 has none to ask for.
    pub(super) async fn count_allowlists(&self) -> Result<(usize, usize), ConnectorError> {
        let step = "CrowdSec Local API allowlists read";
        let response = self
            .ask_as_machine(step, "/v1/allowlists?with_content=true")
            .await?;
        if matches!(response.status, 404 | 405) {
            return Ok((0, 0));
        }
        if !response.is_success() {
            return Err(self.refused(step, &response, None));
        }
        let lists = objects(response.body_json.as_ref());
        let held = lists
            .iter()
            .flat_map(|list| objects(list.get("items")))
            .filter(|item| !js_trim(&read_string(item, "value")).is_empty())
            .count();
        Ok((lists.len(), held))
    }

    /// How many of OneUptime's decisions are in force there, whichever connection made them.
    pub(super) async fn count_own_decisions(&self) -> Result<usize, ConnectorError> {
        let step = "CrowdSec Local API alerts read";
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("scenario", OWN_SCENARIO)
            .append_pair("origin", OWN_ORIGIN)
            .append_pair("has_active_decision", "true")
            .append_pair("limit", "0")
            .finish();
        let response = self
            .ask_as_machine(step, &format!("/v1/alerts?{query}"))
            .await?;
        if !response.is_success() {
            return Err(self.refused(step, &response, None));
        }
        if !matches!(response.body_json, Some(JsValue::Null | JsValue::Array(_))) {
            return Err(ConnectorError::new(format!(
                "{step} returned something other than a list of alerts."
            )));
        }
        let is_ours = |alert: &&&JsObject| {
            objects(alert.get("meta")).iter().any(|mark| {
                read_string(mark, "key") == CONNECTION_MARK
                    && !read_string(mark, "value").is_empty()
            })
        };
        // CrowdSec keeps a decision that ended until it clears it out.
        let is_in_force = |decision: &&&JsObject| {
            read_string(decision, "scenario") == OWN_SCENARIO
                && read_string(decision, "origin") == OWN_ORIGIN
                && seconds_left(&read_string(decision, "duration")).is_none_or(|left| left > 0.0)
        };
        Ok(objects(response.body_json.as_ref())
            .iter()
            .filter(is_ours)
            .map(|alert| {
                objects(alert.get("decisions"))
                    .iter()
                    .filter(is_in_force)
                    .count()
            })
            .sum())
    }

    /// The decisions in force on exactly `value` - an address of scope `Ip`, a range of scope
    /// `Range` - whoever made them, never OneUptime's own (`CrowdSecLapiClient.findDecisionsOn`).
    pub(super) async fn find_decisions_on(
        &self,
        scope: CrowdSecScope,
        value: &str,
    ) -> Result<Vec<HeldDecision>, ConnectorError> {
        let step = "CrowdSec Local API decisions read";
        let Some(wanted) = NetworkAddressBlock::parse(value) else {
            return Err(ConnectorError::new(format!(
                "{value} is not an address or a range CrowdSec holds decisions on."
            )));
        };
        let param_key = match scope {
            CrowdSecScope::Range => "range",
            CrowdSecScope::Ip => "ip",
        };
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair(param_key, value)
            .append_pair("has_active_decision", "true")
            .append_pair("limit", "0")
            .finish();
        let alerts = self.read_alerts(step, &query).await?;
        let mut found: Vec<HeldDecision> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for alert in &alerts {
            let alert_id = read_id_string(alert, "id");
            for decision in objects(alert.get("decisions")) {
                let duration = read_string(decision, "duration");
                if seconds_left(&duration).is_some_and(|left| left <= 0.0) {
                    continue;
                }
                let id = read_id_string(decision, "id");
                let decision_scope = read_string(decision, "scope");
                let decision_value = read_string(decision, "value");
                let scenario = read_string(decision, "scenario");
                let Some(held) = NetworkAddressBlock::parse(&decision_value) else {
                    continue;
                };
                if seen.contains(&id)
                    || scenario == OWN_SCENARIO
                    || !decision_scope.eq_ignore_ascii_case(scope.as_str())
                    || held.text != wanted.text
                {
                    continue;
                }
                seen.insert(id.clone());
                found.push(HeldDecision {
                    id,
                    alert_id: alert_id.clone(),
                    decision_type: read_string(decision, "type"),
                    scope: decision_scope,
                    value: decision_value,
                    origin: read_string(decision, "origin"),
                    scenario,
                    duration,
                });
            }
        }
        Ok(found)
    }

    /// Ends one decision (`CrowdSecLapiClient.deleteDecision`). Done when LAPI ended it, or no
    /// longer has it.
    pub(super) async fn delete_decision(&self, id: &str) -> Result<(), ConnectorError> {
        let step = "CrowdSec Local API decision delete";
        if !is_decision_id(id) {
            return Err(ConnectorError::new(format!(
                "{step}: OneUptime does not know which CrowdSec decision holds it."
            )));
        }
        let response = self
            .ask_as_machine_method(step, Method::DELETE, &format!("/v1/decisions/{id}"), None)
            .await?;
        if response.is_success() {
            return Ok(());
        }
        if matches!(response.status, 404 | 500)
            && is_gone_decision_message(&read_lapi_message(&response))
        {
            return Ok(());
        }
        Err(self.refused(step, &response, None))
    }
}

/// The objects of a list.
fn objects(value: Option<&JsValue>) -> Vec<&JsObject> {
    match value {
        Some(JsValue::Array(items)) => items.iter().filter_map(JsValue::as_object).collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{answer, FakeApi};
    use serde_json::json;

    #[test]
    fn what_is_left_of_a_decision_is_read_as_go_writes_it() {
        for (text, seconds) in [
            ("3h57m38s", Some(14_258.0)),
            ("-1m2s", Some(-62.0)),
            ("1.5s", Some(1.5)),
            ("0s", Some(0.0)),
            ("0", Some(0.0)),
            ("250ms", Some(0.25)),
            ("", None),
            ("4 hours", None),
            ("h", None),
        ] {
            assert_eq!(seconds_left(text), seconds, "{text}");
        }
        assert_eq!(parse_go_duration_ms("1.5s"), Some(1500.0));
        assert!(crowdsec_user_agent().starts_with("OneUptime/"));
        assert!(is_gone_decision_message("decision doesn't exist"));
        assert!(is_gone_decision_message("Not Found"));
        assert!(!is_gone_decision_message("permission denied"));

        for (said, cert) in [
            ("doesn't match expected ou", true),
            ("attempted to auth with tls cert", true),
            ("machine_id in body is required", true),
            ("revoked", true),
            ("unknown", true),
            ("not validated", false),
            ("not found", false),
            ("configured to use", false),
            ("unknown", false),
        ] {
            assert!(!sign_in_hint(said, cert).is_empty());
        }
    }

    #[tokio::test]
    async fn lapi_client_covers_decisions_delete_and_error_branches() {
        let api = FakeApi::new(|req, _| {
            if req.url.ends_with("/v1/watchers/login") {
                return Ok(answer(200, &json!({ "token": "hdr.e30.sig" })));
            }
            if req.url.contains("/v1/alerts?") && req.url.contains("scenario=oneuptime") {
                return Ok(answer(200, &json!({ "not": "a list" })));
            }
            if req.url.contains("/v1/alerts?") && req.url.contains("range=") {
                return Ok(answer(
                    200,
                    &json!([{
                        "id": 10,
                        "decisions": [
                            { "id": 1, "scope": "Range", "value": "203.0.113.0/24", "type": "ban", "origin": "cscli", "scenario": "crowdsecurity/http-probing", "duration": "1h" },
                            { "id": 2, "scope": "Range", "value": "203.0.113.0/24", "type": "ban", "origin": "crowdsec", "scenario": "crowdsecurity/http-probing", "duration": "-5s" },
                            { "id": 3, "scope": "Range", "value": "not-an-ip", "type": "ban", "origin": "cscli", "scenario": "crowdsecurity/http-probing", "duration": "1h" },
                            { "id": 4, "scope": "Range", "value": "203.0.113.0/24", "type": "ban", "origin": "oneuptime", "scenario": "oneuptime/blocklist", "duration": "1h" }
                        ]
                    }]),
                ));
            }
            if req.url.ends_with("/v1/decisions/404") {
                return Ok(answer(404, &json!({ "message": "decision not found" })));
            }
            if req.url.ends_with("/v1/decisions/500") {
                return Ok(answer(500, &json!({ "message": "internal error" })));
            }
            if req.url.ends_with("/v1/decisions/42") {
                return Ok(answer(200, &json!({ "nbDeleted": "1" })));
            }
            Ok(answer(500, &json!({ "message": "unexpected" })))
        });

        let client = LapiClient::new(
            Lapi {
                url: "https://lapi.local:8080".to_owned(),
                machine_id: "m1".to_owned(),
                password: "pw".to_owned(),
                certificates: Certificates::default(),
            },
            api,
        );
        assert!(format!("{client:?}").contains("LapiClient"));
        assert!(client.count_own_decisions().await.is_err());
        assert!(client
            .find_decisions_on(CrowdSecScope::Ip, "not-an-ip")
            .await
            .is_err());
        let found = client
            .find_decisions_on(CrowdSecScope::Range, "203.0.113.0/24")
            .await
            .ok()
            .unwrap_or_default();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "1");

        assert!(client.delete_decision("not-digits").await.is_err());
        assert!(client.delete_decision("42").await.is_ok());
        assert!(client.delete_decision("404").await.is_ok());
        assert!(client.delete_decision("500").await.is_err());
    }
}
