//! A CrowdSec alert as a Detection Finding (OCSF class 2004) (`CrowdSecNormalizer.ts`, #11158).
//!
//! What CrowdSec's http notification plugin sends with its default format (`{{.|toJson}}`): a
//! list of the alerts that matched a profile, each as its Local API (LAPI) models it - the
//! scenario that fired, the source it blames (an address or a range, with its AS and country), the
//! events that filled the bucket (each a list of key/value meta: `source_ip`, `target_user`,
//! `target_fqdn`, `http_path`...), the alert's context (key/value, each value a JSON list), and
//! the decisions LAPI's profile took ("ban for 4h"). The same shape `cscli alerts list -o json`
//! prints, so a team can send what CrowdSec already holds too.
//!
//! Every alert is a Detection Finding; what it is about decides the rest:
//!
//! - detection: a scenario fired (`crowdsecurity/ssh-bf`, an AppSec rule): CrowdSec's own verdict.
//!   Its severity and MITRE ATT&CK techniques are its scenario's
//!   ([`read_crowdsec_scenario`]), and it is what opens cases, through a CrowdSec connection;
//! - manual: a person's decision (`cscli decisions add`, an import);
//! - console: a decision made in CrowdSec's Console;
//! - blocklist: an address on a blocklist CrowdSec pulls (CAPI, lists);
//! - test: `cscli notifications test`'s generic alert;
//! - oneuptime: OneUptime's own ban, back through the plugin: a ban OneUptime made passes LAPI's
//!   profiles like any manual one, and a profile that notifies OneUptime sends it back. Known by
//!   its scenario and its meta, and never read as CrowdSec's verdict, so it can open no case and
//!   trigger no block of its own: no loop.
//!
//! All but a detection are Informational: CrowdSec acted, a person or a list decided. Each one's
//! outcome is the decision it holds - Blocked for a ban, Challenge for a captcha, Logged when
//! nothing was applied (a scenario in simulation mode, or one no profile remediates).
//!
//! The event names the address CrowdSec blamed as its principal, and the host, user and URL the
//! attack went for as its target, so cases gather by the host attacked. Every field of the alert
//! is kept in its attributes, the readable ones under `crowdsec.*` - and its events, of which a
//! bucket can hold hundreds, the first ten whole and all of them summed up a key at a time
//! (`crowdsec.event.target_user`: every user the brute force tried).

use super::crowdsec_scenarios::{
    read_crowdsec_scenario, CrowdSecBehavior, CrowdSecScenarioReading,
};
use super::{event_of, DETECTION_FINDING};
use crate::log_parsers::helpers::{
    build_observables, content_hash_event_uid, payload_attributes, read_number, read_string,
    read_value, source_time_or_now,
};
use crate::log_parsers::js::{
    js_date_parse, js_lower, js_number_to_string, js_prefix, js_string_to_number, js_trim,
};
use crate::log_parsers::json::{js_to_string, parse, JsObject, JsValue};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;
use chrono::{DateTime, Utc};
use regex_automata::meta::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// Who makes the record (`CROWDSEC_VENDOR_NAME`).
pub const VENDOR_NAME: &str = "CrowdSec";
/// The product its events are stored under (`CROWDSEC_PRODUCT_NAME`).
pub const PRODUCT_NAME: &str = "CrowdSec";

/// The scenario OneUptime's own bans are written with: what `cscli decisions list` shows as
/// their reason (`CROWDSEC_ONEUPTIME_SCENARIO`).
pub const CROWDSEC_ONEUPTIME_SCENARIO: &str = "oneuptime/blocklist";
/// The alert meta that marks a ban as one connection's (`CROWDSEC_META_CONNECTION`).
pub const CROWDSEC_META_CONNECTION: &str = "oneuptime_connection";
/// The scenario `cscli notifications test` sends its generic alert as.
pub const CROWDSEC_TEST_ALERT_SCENARIO: &str = "test alert";
/// A ban, as LAPI and its remediation components name it.
pub const CROWDSEC_DECISION_BAN: &str = "ban";
/// A captcha, as LAPI and its remediation components name it.
pub const CROWDSEC_DECISION_CAPTCHA: &str = "captcha";

/// The attribute that says which kind of alert an event is (`CROWDSEC_ALERT_TYPE_ATTRIBUTE`).
pub const CROWDSEC_ALERT_TYPE_ATTRIBUTE: &str = "crowdsec.alert_type";
/// How many of an alert's events are kept whole in its attributes.
pub const CROWDSEC_EVENTS_KEPT_WHOLE: usize = 10;
/// The most distinct values one event or context key is summed up with.
pub const CROWDSEC_VALUES_PER_KEY: usize = 20;
/// The longest a summed-up value gets.
pub const CROWDSEC_SUMMARY_MAX_LENGTH: usize = 1000;

/// Which kind of alert it is (see the top of this module).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrowdSecAlertType {
    /// A scenario fired: CrowdSec's own verdict.
    Detection,
    /// A person's decision.
    Manual,
    /// A decision made in CrowdSec's Console.
    Console,
    /// An address on a blocklist CrowdSec pulls.
    Blocklist,
    /// `cscli notifications test`'s generic alert.
    Test,
    /// OneUptime's own ban, back through the plugin.
    OneUptime,
}

impl CrowdSecAlertType {
    /// As the attribute holds it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Detection => "detection",
            Self::Manual => "manual",
            Self::Console => "console",
            Self::Blocklist => "blocklist",
            Self::Test => "test",
            Self::OneUptime => "oneuptime",
        }
    }
}

/// One decision of an alert, as LAPI writes it (`CrowdSecDecisionReading`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrowdSecDecisionReading {
    /// `ban`, `captcha` or a custom type.
    pub kind: String,
    /// As LAPI says it: "4h" when made, "3h59m49s" left when read back, "-1m2s" ended.
    pub duration: String,
    /// Where it came from (`crowdsec`, `cscli`, `CAPI`...).
    pub origin: String,
    /// `Ip`, `Range`...
    pub scope: String,
    /// The address or range.
    pub value: String,
    /// The scenario that made it.
    pub scenario: String,
    /// LAPI's id of the decision, once it holds it.
    pub id: String,
    /// Whether it was only simulated.
    pub simulated: bool,
}

/// Go's `time.Time.String()`, which LAPI writes an event's time in when it is read back
/// (`models.Event.Timestamp` from ent): "2022-02-12 14:10:23 +0000 UTC", with nanoseconds when it
/// has them (`GO_TIME_STRING`).
const GO_TIME_STRING: &str = r"^([0-9]{4}-[0-9]{2}-[0-9]{2}) ([0-9]{2}:[0-9]{2}:[0-9]{2})(?:\.([0-9]+))? ([+-])([0-9]{2})([0-9]{2}) [A-Za-z0-9+-]+(?: m=[+-][0-9.]+)?$";

static GO_TIME: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(GO_TIME_STRING).ok());

/// Whether the Go time pattern compiled: what a test holds it to.
#[cfg(any(test, feature = "testkit"))]
pub fn go_time_pattern_compiles() -> bool {
    GO_TIME.is_some()
}

/// Go's `String()` of a time as the ISO text `new Date` reads, milliseconds kept.
fn go_time_as_iso(text: &str) -> Option<String> {
    let regex = GO_TIME.as_ref()?;
    let mut captures = regex.create_captures();
    regex.captures(text, &mut captures);
    if !captures.is_match() {
        return None;
    }
    let group = |index: usize| captures.get_group(index).map(|span| &text[span.range()]);
    let fraction = group(3).map_or(String::new(), |digits| {
        format!(".{:0<3}", js_prefix(digits, 3))
    });
    Some(format!(
        "{}T{}{fraction}{}{}:{}",
        group(1)?,
        group(2)?,
        group(4)?,
        group(5)?,
        group(6)?
    ))
}

/// A time as CrowdSec writes one: RFC 3339 (nanoseconds and all), or Go's `String()`
/// (`parseCrowdSecTime`). `None` for what is no time, or a time not after 1970.
pub fn parse_crowdsec_time(value: Option<&JsValue>) -> Option<DateTime<Utc>> {
    let text = js_trim(value?.as_str()?);
    if text.is_empty() {
        return None;
    }
    let iso = go_time_as_iso(text).unwrap_or_else(|| text.to_string());
    js_date_parse(&iso).filter(|parsed| parsed.timestamp_millis() > 0)
}

/// A key and its values, in the order written.
pub type CrowdSecMeta = Vec<(String, Vec<String>)>;

fn add_meta(values: &mut CrowdSecMeta, key: &str, value: &str) {
    let trimmed = js_trim(value);
    if trimmed.is_empty() {
        return;
    }
    match values.iter_mut().find(|(kept_key, _)| kept_key == key) {
        Some((_, kept)) => {
            if !kept.iter().any(|item| item == trimmed) {
                kept.push(trimmed.to_string());
            }
        }
        None => values.push((key.to_string(), vec![trimmed.to_string()])),
    }
}

/// The values of `key`, when it has any.
pub fn meta_values<'a>(meta: &'a CrowdSecMeta, key: &str) -> Option<&'a [String]> {
    meta.iter()
        .find(|(kept_key, _)| kept_key == key)
        .map(|(_, values)| values.as_slice())
}

/// A key/value meta list (an event's meta, an alert's context) as each key's values, in the
/// order written (`readCrowdSecMeta`). A context value is a JSON list of strings
/// (`alertcontext.TruncateContext`); an event's is a string. Keys compare as written, trimmed.
pub fn read_crowdsec_meta(list: Option<&JsValue>) -> CrowdSecMeta {
    let mut values = CrowdSecMeta::new();
    let Some(JsValue::Array(items)) = list else {
        return values;
    };
    for item in items {
        let JsValue::Object(item) = item else {
            continue;
        };
        let Some(JsValue::String(key)) = item.get("key") else {
            continue;
        };
        let key = js_trim(key);
        if key.is_empty() {
            continue;
        }
        match item.get("value") {
            Some(value @ (JsValue::Number(_) | JsValue::Bool(_))) => {
                add_meta(&mut values, key, &js_to_string(value));
            }
            Some(JsValue::String(value)) => {
                let text = js_trim(value);
                if text.starts_with('[') && text.ends_with(']') {
                    if let Some(JsValue::Array(entries)) = parse(text) {
                        for entry in &entries {
                            match entry {
                                JsValue::String(entry) => add_meta(&mut values, key, entry),
                                JsValue::Number(number) => {
                                    add_meta(&mut values, key, &js_number_to_string(*number));
                                }
                                _ => {}
                            }
                        }
                        continue;
                    }
                }
                add_meta(&mut values, key, text);
            }
            _ => {}
        }
    }
    values
}

/// Every event's meta, merged key by key (`readEventsMeta`).
fn read_events_meta(payload: &JsObject) -> CrowdSecMeta {
    let mut merged = CrowdSecMeta::new();
    let Some(JsValue::Array(events)) = read_value(payload, "events") else {
        return merged;
    };
    for event in events {
        let JsValue::Object(event) = event else {
            continue;
        };
        for (key, values) in read_crowdsec_meta(event.get("meta")) {
            for value in values {
                add_meta(&mut merged, &key, &value);
            }
        }
    }
    merged
}

/// An alert's decisions (`readCrowdSecDecisions`).
pub fn read_crowdsec_decisions(payload: &JsObject) -> Vec<CrowdSecDecisionReading> {
    let Some(JsValue::Array(decisions)) = read_value(payload, "decisions") else {
        return Vec::new();
    };
    decisions
        .iter()
        .filter_map(JsValue::as_object)
        .map(|decision| CrowdSecDecisionReading {
            kind: read_string(decision, "type"),
            duration: read_string(decision, "duration"),
            origin: read_string(decision, "origin"),
            scope: read_string(decision, "scope"),
            value: read_string(decision, "value"),
            scenario: read_string(decision, "scenario"),
            id: read_string(decision, "id"),
            simulated: decision.get("simulated") == Some(&JsValue::Bool(true)),
        })
        .collect()
}

/// Whether a payload is a CrowdSec alert: a scenario, the source it blames (a scope and a value),
/// and the bucket fields every alert LAPI models carries (`isCrowdSecAlert`). Falcon's alerts
/// carry a "scenario" too, but no source of that shape and none of the bucket's fields.
pub fn is_crowdsec_alert(payload: &JsObject) -> bool {
    let (Some(JsValue::String(scenario)), Some(JsValue::Object(source))) =
        (payload.get("scenario"), payload.get("source"))
    else {
        return false;
    };
    if js_trim(scenario).is_empty() {
        return false;
    }
    let value = match source.get("value") {
        None | Some(JsValue::Null) => source.get("ip"),
        value => value,
    };
    let (Some(JsValue::String(scope)), Some(JsValue::String(_))) = (source.get("scope"), value)
    else {
        return false;
    };
    if js_trim(scope).is_empty() {
        return false;
    }
    [
        "scenario_hash",
        "scenario_version",
        "leakspeed",
        "events_count",
        "capacity",
    ]
    .iter()
    .any(|key| payload.contains_key(key))
}

/// Which kind of alert it is (`readCrowdSecAlertType`).
pub fn read_crowdsec_alert_type(payload: &JsObject) -> CrowdSecAlertType {
    let scenario = read_string(payload, "scenario");
    let scenario = js_trim(&scenario);
    let kind = js_lower(js_trim(&read_string(payload, "kind")));
    let decisions = read_crowdsec_decisions(payload);
    let meta = read_crowdsec_meta(read_value(payload, "meta"));

    if scenario == CROWDSEC_ONEUPTIME_SCENARIO
        || meta_values(&meta, CROWDSEC_META_CONNECTION).is_some()
        || decisions
            .iter()
            .any(|decision| decision.scenario == CROWDSEC_ONEUPTIME_SCENARIO)
    {
        return CrowdSecAlertType::OneUptime;
    }
    if scenario == CROWDSEC_TEST_ALERT_SCENARIO {
        return CrowdSecAlertType::Test;
    }
    let origin = decisions
        .first()
        .map_or("", |decision| decision.origin.as_str());
    if kind == "capi" || origin == "CAPI" || origin == "lists" {
        return CrowdSecAlertType::Blocklist;
    }
    if kind == "papi" || origin == "console" {
        return CrowdSecAlertType::Console;
    }
    if kind == "cscli" || origin == "cscli" || origin == "cscli-import" {
        return CrowdSecAlertType::Manual;
    }
    CrowdSecAlertType::Detection
}

/// Whether a normalized event is a scenario's detection: what may open a case (`isDetection`).
pub fn is_detection(event: &NormalizedEvent) -> bool {
    event
        .attributes
        .get(CROWDSEC_ALERT_TYPE_ATTRIBUTE)
        .and_then(Value::as_str)
        == Some(CrowdSecAlertType::Detection.as_str())
}

/// What a decision did, as the event's outcome (OCSF disposition) (`outcomeOf`).
fn outcome_of(decision: Option<&CrowdSecDecisionReading>, simulated: bool) -> &'static str {
    let Some(decision) = decision.filter(|_| !simulated) else {
        return "Logged";
    };
    match js_lower(&decision.kind).as_str() {
        CROWDSEC_DECISION_BAN => "Blocked",
        CROWDSEC_DECISION_CAPTCHA => "Challenge",
        _ => "Other",
    }
}

/// "banned for 4h", "challenged for 4h", or what a custom type did; empty for none
/// (`describeDecision`).
pub fn describe_decision(decision: Option<&CrowdSecDecisionReading>) -> String {
    let Some(decision) = decision.filter(|decision| !decision.kind.is_empty()) else {
        return String::new();
    };
    let done = match js_lower(&decision.kind).as_str() {
        CROWDSEC_DECISION_BAN => "banned".to_string(),
        CROWDSEC_DECISION_CAPTCHA => "challenged".to_string(),
        _ => format!("given a {} decision", decision.kind),
    };
    let duration = js_trim(&decision.duration);
    if !duration.is_empty() && !duration.starts_with('-') {
        format!("{done} for {duration}")
    } else {
        done
    }
}

/// The first value of the first list that has one (`firstOf`).
fn first_of(lists: &[Option<&[String]>]) -> String {
    lists
        .iter()
        .flatten()
        .find(|list| !list.is_empty())
        .and_then(|list| list.first())
        .cloned()
        .unwrap_or_default()
}

/// A key's values summed up: the first ones, comma-joined, cut at the summary's length
/// (`summary`).
fn summary(values: &[String]) -> String {
    let text = values
        .iter()
        .take(CROWDSEC_VALUES_PER_KEY)
        .cloned()
        .collect::<Vec<_>>()
        .join(",");
    js_prefix(&text, CROWDSEC_SUMMARY_MAX_LENGTH).to_string()
}

/// A port, or 0 for what is none (`readPort`).
fn read_port(text: &str) -> i32 {
    let port = js_string_to_number(text);
    if port.fract() == 0.0 && port > 0.0 && port <= 65535.0 {
        // In range, as checked: no truncation.
        port as i32
    } else {
        0
    }
}

/// What the event says happened (`describe`).
fn describe(
    kind: CrowdSecAlertType,
    title: &str,
    who: &str,
    target_host: &str,
    decision: Option<&CrowdSecDecisionReading>,
    simulated: bool,
) -> String {
    let done = describe_decision(decision);
    let or_acted = if done.is_empty() {
        "acted on"
    } else {
        done.as_str()
    };
    match kind {
        CrowdSecAlertType::OneUptime => {
            let tail = if done.is_empty() {
                String::new()
            } else {
                format!(": {done}")
            };
            format!("OneUptime's ban of {who} is held by CrowdSec{tail}")
        }
        CrowdSecAlertType::Test => {
            format!("CrowdSec's test notification (cscli notifications test), for {who}")
        }
        CrowdSecAlertType::Blocklist => {
            let tail = if done.is_empty() {
                String::new()
            } else {
                format!(", {done}")
            };
            format!("{who} is on the CrowdSec blocklist {title}{tail}")
        }
        CrowdSecAlertType::Console => {
            format!("{who} {or_acted} from CrowdSec's Console ({title})")
        }
        CrowdSecAlertType::Manual => format!("{who} {or_acted} by hand in CrowdSec ({title})"),
        CrowdSecAlertType::Detection => {
            let on = if target_host.is_empty() {
                String::new()
            } else {
                format!(" on {target_host}")
            };
            let outcome = if simulated {
                " (simulation mode: nothing applied)".to_string()
            } else if done.is_empty() {
                String::new()
            } else {
                format!(", {done}")
            };
            format!("{title} from {who}{on}{outcome}")
        }
    }
}

/// What an alert is read as, before its attributes (`normalize`'s readings).
struct Reading<'a> {
    payload: &'a JsObject,
    kind: CrowdSecAlertType,
    scenario: CrowdSecScenarioReading,
    decisions: Vec<CrowdSecDecisionReading>,
    context: CrowdSecMeta,
    events_meta: CrowdSecMeta,
    simulated: bool,
}

/// Every field as it came, the first events whole, and the readable ones under `crowdsec.*`
/// (`readAttributes`).
fn read_attributes(reading: &Reading<'_>) -> serde_json::Map<String, Value> {
    let payload = reading.payload;
    let events = read_value(payload, "events");
    let (event_count, attributes) = match events {
        Some(JsValue::Array(events)) => {
            let mut trimmed = payload.clone();
            trimmed.insert(
                "events".to_string(),
                JsValue::Array(
                    events
                        .iter()
                        .take(CROWDSEC_EVENTS_KEPT_WHOLE)
                        .cloned()
                        .collect(),
                ),
            );
            (events.len(), payload_attributes(&trimmed))
        }
        _ => (0, payload_attributes(payload)),
    };
    let mut attributes = attributes;
    let mut set = |key: String, value: String| {
        if !value.is_empty() {
            attributes.insert(key, Value::String(value));
        }
    };
    let number = |path: &str| {
        read_number(payload, path)
            .map(js_number_to_string)
            .unwrap_or_default()
    };

    set(
        CROWDSEC_ALERT_TYPE_ATTRIBUTE.to_string(),
        reading.kind.as_str().to_string(),
    );
    for (key, path) in [
        ("crowdsec.scenario", "scenario"),
        ("crowdsec.scenario_version", "scenario_version"),
        ("crowdsec.scenario_hash", "scenario_hash"),
        ("crowdsec.kind", "kind"),
        ("crowdsec.machine_id", "machine_id"),
        ("crowdsec.alert_id", "id"),
        ("crowdsec.uuid", "uuid"),
        ("crowdsec.message", "message"),
    ] {
        set(key.to_string(), read_string(payload, path));
    }
    set(
        "crowdsec.simulated".to_string(),
        reading.simulated.to_string(),
    );
    set(
        "crowdsec.remediation".to_string(),
        (payload.get("remediation") == Some(&JsValue::Bool(true))).to_string(),
    );
    set("crowdsec.events_count".to_string(), number("events_count"));
    set(
        "crowdsec.events_kept".to_string(),
        event_count.min(CROWDSEC_EVENTS_KEPT_WHOLE).to_string(),
    );
    set("crowdsec.capacity".to_string(), number("capacity"));
    for (key, path) in [
        ("crowdsec.leakspeed", "leakspeed"),
        ("crowdsec.start_at", "start_at"),
        ("crowdsec.stop_at", "stop_at"),
    ] {
        set(key.to_string(), read_string(payload, path));
    }

    if reading.kind == CrowdSecAlertType::Detection {
        set(
            "crowdsec.behavior".to_string(),
            reading.scenario.behavior.as_str().to_string(),
        );
        set(
            "crowdsec.behavior_from".to_string(),
            if reading.scenario.is_from_hub {
                "hub"
            } else {
                "name"
            }
            .to_string(),
        );
    } else {
        set(
            "crowdsec.behavior".to_string(),
            CrowdSecBehavior::Unknown.as_str().to_string(),
        );
    }

    for key in [
        "scope",
        "value",
        "ip",
        "range",
        "as_number",
        "as_name",
        "cn",
        "latitude",
        "longitude",
    ] {
        set(
            format!("crowdsec.source.{key}"),
            read_string(payload, &format!("source.{key}")),
        );
    }

    for (index, decision) in reading.decisions.iter().enumerate() {
        let prefix = format!("crowdsec.decisions.{index}");
        for (key, value) in [
            ("type", &decision.kind),
            ("duration", &decision.duration),
            ("origin", &decision.origin),
            ("scope", &decision.scope),
            ("value", &decision.value),
            ("scenario", &decision.scenario),
            ("id", &decision.id),
        ] {
            set(format!("{prefix}.{key}"), value.clone());
        }
    }

    for (key, values) in &reading.context {
        set(format!("crowdsec.context.{key}"), summary(values));
    }
    for (key, values) in &reading.events_meta {
        set(format!("crowdsec.event.{key}"), summary(values));
    }

    attributes
}

/// A CrowdSec alert as the Detection Finding OneUptime keeps (`normalize`).
pub fn normalize(payload: &JsObject) -> NormalizedEvent {
    let kind = read_crowdsec_alert_type(payload);
    let scenario = js_trim(&read_string(payload, "scenario")).to_string();
    let reading = read_crowdsec_scenario(&scenario);
    let decisions = read_crowdsec_decisions(payload);
    let simulated = payload.get("simulated") == Some(&JsValue::Bool(true))
        || decisions.first().is_some_and(|decision| decision.simulated);
    let context = read_crowdsec_meta(read_value(payload, "meta"));
    let events_meta = read_events_meta(payload);

    let scope = js_lower(js_trim(&read_string(payload, "source.scope")));
    let source_value = js_trim(&read_string(payload, "source.value")).to_string();
    let source_ip = match js_trim(&read_string(payload, "source.ip")) {
        "" if scope == "ip" => source_value.clone(),
        ip => ip.to_string(),
    };
    let source_range = match js_trim(&read_string(payload, "source.range")) {
        "" if scope == "range" => source_value.clone(),
        range => range.to_string(),
    };

    let target_host = first_of(&[
        meta_values(&events_meta, "target_fqdn"),
        meta_values(&context, "target_fqdn"),
        meta_values(&events_meta, "target_host"),
        meta_values(&context, "target_host"),
        meta_values(&events_meta, "machine"),
    ]);
    let target_user = first_of(&[
        meta_values(&events_meta, "target_user"),
        meta_values(&context, "target_user"),
    ]);
    let target_resource = first_of(&[
        meta_values(&context, "target_uri"),
        meta_values(&events_meta, "target_uri"),
        meta_values(&events_meta, "http_path"),
    ]);
    let target_ip = first_of(&[
        meta_values(&events_meta, "target_ip"),
        meta_values(&events_meta, "dst_ip"),
    ]);
    let target_port = read_port(&first_of(&[
        meta_values(&events_meta, "target_port"),
        meta_values(&events_meta, "dst_port"),
    ]));

    let is_detection = kind == CrowdSecAlertType::Detection;
    let severity = if is_detection {
        reading.severity
    } else {
        OcsfSeverity::Informational
    };
    let title = [reading.label.as_str(), scenario.as_str()]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or("CrowdSec alert")
        .to_string();
    let who = [
        source_value.as_str(),
        source_ip.as_str(),
        source_range.as_str(),
    ]
    .into_iter()
    .find(|text| !text.is_empty())
    .unwrap_or("an unknown source")
    .to_string();

    let times = if is_detection {
        ["stop_at", "start_at", "created_at"]
    } else {
        ["created_at", "stop_at", "start_at"]
    };
    let time = times
        .iter()
        .find_map(|path| parse_crowdsec_time(read_value(payload, path)));
    let uuid = js_trim(&read_string(payload, "uuid")).to_string();
    let (time, stored_time_range) = source_time_or_now(time, false);

    let decision = decisions.first();
    let mut observed: Vec<String> = vec![
        source_ip.clone(),
        source_range.clone(),
        target_host.clone(),
        target_user.clone(),
        target_ip.clone(),
    ];
    observed.extend(decisions.iter().map(|decision| decision.value.clone()));

    let mut event = event_of(DETECTION_FINDING, severity);
    event.time = time;
    event.stored_time_range = stored_time_range;
    event.event_uid = if uuid.is_empty() {
        content_hash_event_uid(payload)
    } else {
        format!("crowdsec:{uuid}")
    };
    event.activity_name = "Create".to_string();
    event.status_name = outcome_of(decision, simulated).to_string();
    event.message = describe(kind, &title, &who, &target_host, decision, simulated);
    event.vendor_name = VENDOR_NAME.to_string();
    event.product_name = PRODUCT_NAME.to_string();
    event.rule_id = scenario.clone();
    event.rule_name = title;
    if is_detection {
        event.mitre_tactics = reading.tactics.clone();
        event.mitre_techniques = reading.techniques.clone();
    }
    event.principal_ip = source_ip;
    event.target_user = target_user;
    event.target_host = target_host;
    event.target_ip = target_ip;
    event.target_port = target_port;
    event.target_resource = target_resource;
    event.observables = build_observables(&observed);
    event.attributes = read_attributes(&Reading {
        payload,
        kind,
        scenario: reading,
        decisions,
        context,
        events_meta,
        simulated,
    });
    event
}
