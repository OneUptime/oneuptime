//! A Cloudflare firewall event - one row of the `firewallEventsAdaptive` dataset - as an OCSF
//! HTTP Activity event (`CloudflareNormalizer.ts`,
//! <https://developers.cloudflare.com/analytics/graphql-api/tutorials/querying-firewall-events/>).
//!
//! A row is one rule acting on one request at Cloudflare's edge. The dataset is sampled when the
//! edge is busy: a row then stands for `sampleInterval` requests like it.
//!
//! Cloudflare spells its actions and sources three ways (`managed_challenge`, `managedChallenge`,
//! `managedchallenge`), so they are read without regard to case or separators, and stored as its
//! field reference writes them
//! (<https://developers.cloudflare.com/logs/reference/security-fields/>).

use super::event_of;
use crate::edge_action::{
    read_edge_sample_interval, EdgeAction, EDGE_ACTION_ATTRIBUTE, EDGE_SAMPLE_INTERVAL_ATTRIBUTE,
};
use crate::log_parsers::helpers::{
    build_observables, content_hash_event_uid, parse_event_time, read_string, read_value,
    source_time_or_now,
};
use crate::log_parsers::js::{js_lower, js_prefix, js_string_to_number, js_trim};
use crate::log_parsers::json::{js_to_string, JsObject, JsValue};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::log_parsers::request_outcome::{
    request_outcome_from_status_code, SecurityEventRequestOutcome,
};
use crate::log_parsers::sensitive_file_probe::{
    read_sensitive_file_request, read_sensitive_path, SensitiveFileAnswer, SensitiveFileRequest,
};
use crate::log_parsers::web_attack::{
    read_web_attack_kind, request_attributes, WebAttackKind, WEB_ATTACK_KIND_ATTRIBUTE,
    WEB_HTTP_ACTIVITY_CLASS_UID, WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE,
    WEB_SENSITIVE_FILE_PATH_ATTRIBUTE,
};
use crate::normalized_event::NormalizedEvent;
use serde_json::{Map, Value};

/// Who makes the record.
pub const VENDOR_NAME: &str = "Cloudflare";
/// The product its events are stored under.
pub const PRODUCT_NAME: &str = "Cloudflare WAF";

const HTTP_ACTIVITY: (i32, &str) = (WEB_HTTP_ACTIVITY_CLASS_UID, "HTTP Activity");
const CLIENT_ADDRESS: &str = "client.address";

const MAX_TARGET_LENGTH: usize = 2000;
const MAX_MESSAGE_TARGET_LENGTH: usize = 300;
const MAX_ATTRIBUTE_LENGTH: usize = 1000;

/// The zone a row was read from: the rows do not name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudflareZone {
    /// Its id.
    pub tag: String,
    /// Its name, a domain.
    pub name: String,
}

/// Every action Cloudflare names, and what it means.
const ACTIONS: [(&str, EdgeAction); 27] = [
    ("unknown", EdgeAction::Other),
    ("allow", EdgeAction::LetThrough),
    ("block", EdgeAction::Blocked),
    ("challenge", EdgeAction::Challenged),
    ("jschallenge", EdgeAction::Challenged),
    ("managedChallenge", EdgeAction::Challenged),
    ("log", EdgeAction::Logged),
    ("skip", EdgeAction::LetThrough),
    ("bypass", EdgeAction::LetThrough),
    ("drop", EdgeAction::Blocked),
    ("connectionClose", EdgeAction::Blocked),
    ("forceConnectionClose", EdgeAction::Blocked),
    ("challengeSolved", EdgeAction::PassedChallenge),
    ("challengeFailed", EdgeAction::Blocked),
    ("challengeBypassed", EdgeAction::PassedChallenge),
    ("jschallengeSolved", EdgeAction::PassedChallenge),
    ("jschallengeFailed", EdgeAction::Blocked),
    ("jschallengeBypassed", EdgeAction::PassedChallenge),
    (
        "managedChallengeNonInteractiveSolved",
        EdgeAction::PassedChallenge,
    ),
    (
        "managedChallengeInteractiveSolved",
        EdgeAction::PassedChallenge,
    ),
    ("managedChallengeBypassed", EdgeAction::PassedChallenge),
    ("managedChallengeSkipped", EdgeAction::PassedChallenge),
    ("managedChallengeFailed", EdgeAction::Blocked),
    ("precursorInterstitialPageIssued", EdgeAction::Challenged),
    (
        "precursorInterstitialPageBypassed",
        EdgeAction::PassedChallenge,
    ),
    (
        "precursorInterstitialPageSolved",
        EdgeAction::PassedChallenge,
    ),
    (
        "precursorInterstitialPageIssuanceWithheld",
        EdgeAction::Other,
    ),
];

/// Every part of Cloudflare that acts on a request, and what its own pages call it.
const SOURCES: [(&str, &str); 24] = [
    ("unknown", "Cloudflare"),
    ("asn", "IP Access rules (ASN)"),
    ("country", "IP Access rules (country)"),
    ("ip", "IP Access rules"),
    ("ipRange", "IP Access rules (IP range)"),
    ("securityLevel", "Security Level"),
    ("zoneLockdown", "Zone Lockdown"),
    ("waf", "WAF (legacy)"),
    ("firewallRules", "Firewall Rules"),
    ("uaBlock", "User Agent Blocking"),
    ("rateLimit", "Rate limiting rules"),
    ("bic", "Browser Integrity Check"),
    ("hot", "Hotlink Protection"),
    ("l7ddos", "HTTP DDoS protection"),
    ("validation", "Request validation"),
    ("botFight", "Bot Fight Mode"),
    ("apiShield", "API Shield"),
    ("botManagement", "Bot Management"),
    ("dlp", "Data Loss Prevention"),
    ("firewallManaged", "WAF managed rules"),
    ("firewallCustom", "WAF custom rules"),
    ("apiShieldSchemaValidation", "API Shield schema validation"),
    ("apiShieldTokenValidation", "API Shield token validation"),
    (
        "apiShieldSequenceMitigation",
        "API Shield sequence mitigation",
    ),
];

fn text(raw: &JsObject, key: &str) -> String {
    js_trim(&read_string(raw, key)).to_owned()
}

/// A field as a whole number; 0 for anything else.
fn whole_number(raw: &JsObject, key: &str) -> i64 {
    let number = match read_value(raw, key) {
        Some(JsValue::Number(number)) => *number,
        Some(value) => js_string_to_number(js_trim(&js_to_string(value))),
        None => 0.0,
    };
    if number.fract() == 0.0 && number >= 0.0 {
        number as i64
    } else {
        0
    }
}

/// A value without its case and separators.
fn value_key(value: &str) -> String {
    js_lower(value)
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// An action as the field reference writes it, and what it means; one it does not name as it
/// came.
fn read_action(raw: &JsObject) -> (String, EdgeAction) {
    let action = text(raw, "action");
    let key = value_key(&action);
    match ACTIONS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&key))
    {
        Some((name, means)) => ((*name).to_owned(), *means),
        None => (action, EdgeAction::Other),
    }
}

/// What acted, as the field reference writes it, and its label.
fn read_source(raw: &JsObject) -> (String, String) {
    let source = text(raw, "source");
    let key = value_key(&source);
    match SOURCES
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&key))
    {
        Some((name, label)) => ((*name).to_owned(), (*label).to_owned()),
        None if source.is_empty() => (source, "Cloudflare".to_owned()),
        None => (source.clone(), source),
    }
}

/// Whether a row is an event: it says when, what was done and to which request.
pub fn is_recognized(raw: &JsObject) -> bool {
    parse_event_time(read_value(raw, "datetime")).is_some()
        && !(text(raw, "rayName").is_empty() && text(raw, "clientIP").is_empty())
        && !text(raw, "action").is_empty()
}

/// The path asked for, with its query.
fn target_of(raw: &JsObject) -> String {
    let (path, query) = (
        text(raw, "clientRequestPath"),
        text(raw, "clientRequestQuery"),
    );
    match query.as_str() {
        "" => path,
        query if query.starts_with('?') => format!("{path}{query}"),
        query => format!("{path}?{query}"),
    }
}

fn attack_kind(raw: &JsObject) -> Option<WebAttackKind> {
    read_web_attack_kind(&target_of(raw)).or_else(|| read_web_attack_kind(&text(raw, "userAgent")))
}

/// Whether a row belongs among the security events. A request a rule of the customer's own let
/// through (a health check, an office address) is theirs, unless it carried an attack.
pub fn is_security_relevant(raw: &JsObject) -> bool {
    read_action(raw).1 != EdgeAction::LetThrough
        || attack_kind(raw).is_some()
        || matches!(
            value_key(&text(raw, "wafAttackScoreClass")).as_str(),
            "attack" | "likelyattack"
        )
}

/// A row's id. A request keeps its Ray ID, and each rule that acted on it its place in the chain,
/// so a row read again is the same event.
pub fn event_uid(raw: &JsObject, zone: &CloudflareZone) -> String {
    let ray = text(raw, "rayName");
    if ray.is_empty() {
        return content_hash_event_uid(raw);
    }
    format!(
        "cloudflare:{}:{ray}:{}:{}:{}:{}",
        zone.tag,
        whole_number(raw, "matchIndex"),
        read_source(raw).0,
        text(raw, "ruleId"),
        read_action(raw).0,
    )
}

/// How far the request got. One stopped at the edge never reached the app; of one let through
/// the origin's answer says; and of a challenge passed only that the visitor may go on, not what
/// became of the request.
fn outcome_of(raw: &JsObject, action: EdgeAction) -> Option<SecurityEventRequestOutcome> {
    if action.stopped_at_the_edge() {
        return Some(SecurityEventRequestOutcome::Rejected);
    }
    if !matches!(action, EdgeAction::Logged | EdgeAction::LetThrough) {
        return None;
    }
    let status = i32::try_from(whole_number(raw, "originResponseStatus")).ok()?;
    request_outcome_from_status_code(status)
}

fn severity_of(
    action: EdgeAction,
    outcome: Option<SecurityEventRequestOutcome>,
    attack: Option<WebAttackKind>,
) -> OcsfSeverity {
    match (action, outcome) {
        (EdgeAction::PassedChallenge, _) => OcsfSeverity::Informational,
        (EdgeAction::Logged | EdgeAction::LetThrough, _)
            if attack == Some(WebAttackKind::Log4Shell) =>
        {
            OcsfSeverity::High
        }
        (EdgeAction::Logged | EdgeAction::LetThrough, outcome) => match outcome {
            Some(SecurityEventRequestOutcome::Errored) => OcsfSeverity::High,
            Some(SecurityEventRequestOutcome::Rejected) => OcsfSeverity::Low,
            _ => OcsfSeverity::Medium,
        },
        _ => OcsfSeverity::Low,
    }
}

/// What a request for a file that holds secrets got. One the edge refused was refused; of one
/// that reached the app the origin's answer is read, not the edge's.
fn sensitive_request(
    target: &str,
    outcome: Option<SecurityEventRequestOutcome>,
    origin_status: i64,
) -> Option<SensitiveFileRequest> {
    match outcome? {
        SecurityEventRequestOutcome::Rejected => {
            read_sensitive_path(target).map(|path| SensitiveFileRequest {
                path,
                answer: SensitiveFileAnswer::Refused,
            })
        }
        SecurityEventRequestOutcome::ReachedApp => {
            read_sensitive_file_request(target, i32::try_from(origin_status).ok()?, "", None)
        }
        _ => None,
    }
}

/// OCSF's disposition of an action.
fn disposition_of(action: &str, means: EdgeAction) -> (i32, &'static str) {
    match (action, means) {
        ("drop" | "connectionClose" | "forceConnectionClose", _) => (6, "Dropped"),
        ("unknown" | "", _) => (0, "Unknown"),
        (_, EdgeAction::Blocked) => (2, "Blocked"),
        (_, EdgeAction::Challenged) => (23, "Challenge"),
        (_, EdgeAction::PassedChallenge | EdgeAction::LetThrough) => (1, "Allowed"),
        (_, EdgeAction::Logged) => (17, "Logged"),
        (_, EdgeAction::Other) => (99, "Other"),
    }
}

/// The attributes an event keeps: text, and only what is said.
#[derive(Default)]
struct Attributes(Map<String, Value>);

impl Attributes {
    fn set(&mut self, key: &str, value: &str) {
        if !value.is_empty() {
            let cut = js_prefix(value, MAX_ATTRIBUTE_LENGTH);
            self.0.insert(key.to_owned(), Value::from(cut));
        }
    }

    /// A status of 0 is one that was not given.
    fn set_status(&mut self, key: &str, status: i64) {
        if status != 0 {
            self.set(key, &status.to_string());
        }
    }
}

/// The event a row of `zone` is.
pub fn normalize(raw: &JsObject, zone: &CloudflareZone) -> NormalizedEvent {
    let (action, means) = read_action(raw);
    let (source, source_label) = read_source(raw);
    let (disposition_id, disposition) = disposition_of(&action, means);
    let client_ip = text(raw, "clientIP");
    let host = text(raw, "clientRequestHTTPHost");
    let method = text(raw, "clientRequestHTTPMethodName").to_uppercase();
    let whole_target = target_of(raw);
    let target = js_prefix(&whole_target, MAX_TARGET_LENGTH);
    let scheme = js_lower(&text(raw, "clientRequestScheme"));
    let rule_id = text(raw, "ruleId");
    let rule = text(raw, "description");
    let origin_status = whole_number(raw, "originResponseStatus");
    let edge_status = whole_number(raw, "edgeResponseStatus");
    let attack = attack_kind(raw);
    let outcome = outcome_of(raw, means);

    let mut kept = Attributes::default();
    kept.set("disposition", disposition);
    kept.set("disposition_id", &disposition_id.to_string());
    kept.set(EDGE_ACTION_ATTRIBUTE, means.as_str());
    let interval = read_edge_sample_interval(read_value(raw, "sampleInterval")).to_string();
    kept.set(EDGE_SAMPLE_INTERVAL_ATTRIBUTE, &interval);
    kept.set("cloudflare.sample_interval", &interval);
    kept.set("cloudflare.zone.id", &zone.tag);
    kept.set("cloudflare.zone.name", &zone.name);
    kept.set("cloudflare.action", &action);
    kept.set("cloudflare.source", &source);
    kept.set(
        "cloudflare.match_index",
        &whole_number(raw, "matchIndex").to_string(),
    );
    for (key, field) in [
        ("cloudflare.ray_id", "rayName"),
        ("cloudflare.rule.id", "ruleId"),
        ("cloudflare.ruleset.id", "rulesetId"),
        ("cloudflare.rule.ref", "ref"),
        ("cloudflare.rule.description", "description"),
        ("cloudflare.client.country", "clientCountryName"),
        ("cloudflare.client.asn", "clientAsn"),
        ("cloudflare.client.asn_name", "clientASNDescription"),
        ("cloudflare.edge.colo", "edgeColoName"),
        ("cloudflare.request.protocol", "clientRequestHTTPProtocol"),
        ("cloudflare.waf.attack_score_class", "wafAttackScoreClass"),
        ("cloudflare.bot.score", "botScore"),
        (request_attributes::USER_AGENT, "userAgent"),
    ] {
        kept.set(key, &text(raw, field));
    }
    // The first request of a chain has no originator: Cloudflare writes zeros.
    let originator = text(raw, "originatorRayName");
    if !originator.trim_matches('0').is_empty() {
        kept.set("cloudflare.originator_ray_id", &originator);
    }
    kept.set("cloudflare.request.scheme", &scheme);
    kept.set_status("cloudflare.edge.status_code", edge_status);
    kept.set_status(request_attributes::STATUS_CODE, edge_status);
    kept.set_status("cloudflare.origin.status_code", origin_status);
    kept.set(request_attributes::METHOD, &method);
    kept.set(CLIENT_ADDRESS, &client_ip);
    let url = match (host.as_str(), scheme.as_str()) {
        ("", _) => target.to_owned(),
        (host, "") => format!("https://{host}{target}"),
        (host, scheme) => format!("{scheme}://{host}{target}"),
    };
    if !url.is_empty() {
        let url = Value::from(js_prefix(&url, MAX_TARGET_LENGTH));
        kept.0.insert(request_attributes::URL.to_owned(), url);
    }
    if let Some(kind) = attack {
        kept.set(WEB_ATTACK_KIND_ATTRIBUTE, kind.as_str());
    } else if let Some(sensitive) = sensitive_request(target, outcome, origin_status) {
        kept.set(
            WEB_ATTACK_KIND_ATTRIBUTE,
            WebAttackKind::SensitiveFile.as_str(),
        );
        kept.set(WEB_SENSITIVE_FILE_PATH_ATTRIBUTE, sensitive.path);
        kept.set(
            WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE,
            sensitive.answer.as_str(),
        );
    }

    let asked = format!("{host}{target}");
    let request = match (
        method.as_str(),
        js_prefix(&asked, MAX_MESSAGE_TARGET_LENGTH),
    ) {
        ("", "") => "a request".to_owned(),
        (method, "") => method.to_owned(),
        ("", asked) => asked.to_owned(),
        (method, asked) => format!("{method} {asked}"),
    };
    let did = match means {
        EdgeAction::Blocked => "Cloudflare blocked",
        EdgeAction::Challenged => "Cloudflare challenged",
        EdgeAction::PassedChallenge => "Passed a Cloudflare challenge",
        EdgeAction::Logged => "Cloudflare logged",
        EdgeAction::LetThrough => "Cloudflare let through",
        EdgeAction::Other => "Cloudflare acted on",
    };
    let from = if client_ip.is_empty() {
        String::new()
    } else {
        format!(" from {client_ip}")
    };
    let by = if rule.is_empty() {
        source_label.clone()
    } else {
        format!("{source_label}: {rule}")
    };
    // The managed rules look for exploits of what faces the internet, and the DDoS protection for
    // floods; a rule of the customer's own looks for anything.
    let (tactic, technique) =
        if attack.is_some() || matches!(source.as_str(), "firewallManaged" | "waf") {
            (Some("TA0001"), Some("T1190"))
        } else if source == "l7ddos" {
            (Some("TA0040"), Some("T1499"))
        } else {
            (None, None)
        };
    let only = |id: Option<&str>| id.map(str::to_owned).into_iter().collect::<Vec<_>>();
    let (time, stored_time_range) =
        source_time_or_now(parse_event_time(read_value(raw, "datetime")), false);

    NormalizedEvent {
        time,
        stored_time_range,
        event_uid: event_uid(raw, zone),
        activity_name: method,
        status_name: disposition.to_owned(),
        message: format!("{did} {request}{from} ({by})"),
        vendor_name: VENDOR_NAME.to_owned(),
        product_name: PRODUCT_NAME.to_owned(),
        rule_id,
        rule_name: if rule.is_empty() { source_label } else { rule },
        mitre_tactics: only(tactic),
        mitre_techniques: only(technique),
        observables: build_observables(&[&client_ip, &host]),
        principal_ip: client_ip,
        target_host: host,
        target_resource: target.to_owned(),
        attributes: kept.0,
        request_outcome: outcome.map(|outcome| outcome.as_str().to_owned()),
        ..event_of(HTTP_ACTIVITY, severity_of(means, outcome, attack))
    }
}
