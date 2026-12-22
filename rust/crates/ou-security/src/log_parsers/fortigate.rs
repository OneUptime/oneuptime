//! Fortinet FortiGate's own syslog (`FortiGateLogParser.ts`): `key=value` pairs, a value
//! quoted or up to the next space. An IPS or antivirus finding, denied traffic, a VPN or
//! administrator sign-in and a configuration change become events; accepted traffic stays a log.

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

use super::format::SecurityLogFormat;
use super::helpers::parse_event_time;
use super::js::{js_len, js_lower, js_prefix, js_trim};
use super::json::JsValue;
use super::log_line::{
    build_log_security_event, cut_text, pick_address, prefixed, read_ip_address, read_port,
    read_remote_ip_address, LogSecurityEventInput, SecurityLogLine,
};
use super::ocsf::OcsfSeverity;
use super::security_device::read_action_status;
use crate::normalized_event::NormalizedEvent;

/// The vendor every FortiGate event names.
pub const FORTIGATE_VENDOR_NAME: &str = "Fortinet";
/// The product every FortiGate event names.
pub const FORTIGATE_PRODUCT_NAME: &str = "FortiGate";

const AUTHENTICATION: i32 = 3002;
const DETECTION_FINDING: i32 = 2004;
const NETWORK_ACTIVITY: i32 = 4001;
const HTTP_ACTIVITY: i32 = 4002;
const API_ACTIVITY: i32 = 6003;
const MAX_PAIRS: usize = 200;
const MAX_KEY_LENGTH: usize = 64;
const MAX_VALUE_LENGTH: usize = 2000;

/// The UTM subtypes that are a threat found.
pub const FORTIGATE_THREAT_SUBTYPES: [&str; 4] = ["ips", "virus", "anomaly", "waf"];
/// The actions that stopped something.
pub const FORTIGATE_BLOCK_ACTIONS: [&str; 9] = [
    "deny",
    "block",
    "blocked",
    "drop",
    "dropped",
    "reset",
    "reject",
    "quarantine",
    "clear_session",
];
const SIGN_IN_WORDS: [&str; 2] = ["login", "authentication"];
const SIGN_OUT_WORDS: [&str; 3] = ["logout", "log out", "logoff"];
const FAILED_WORDS: [&str; 3] = ["fail", "denied", "invalid"];
const CONFIG_CHANGE_ACTIONS: [&str; 8] = [
    "add", "edit", "delete", "set", "move", "clone", "rename", "unset",
];

fn severity_of(value: &str) -> Option<OcsfSeverity> {
    match value {
        "critical" => Some(OcsfSeverity::Critical),
        "high" => Some(OcsfSeverity::High),
        "medium" => Some(OcsfSeverity::Medium),
        "low" => Some(OcsfSeverity::Low),
        "info" | "informational" => Some(OcsfSeverity::Informational),
        _ => None,
    }
}

fn level_of(value: &str) -> Option<OcsfSeverity> {
    match value {
        "emergency" => Some(OcsfSeverity::Critical),
        "alert" | "critical" => Some(OcsfSeverity::High),
        "error" | "warning" => Some(OcsfSeverity::Medium),
        "notice" | "information" => Some(OcsfSeverity::Low),
        "debug" => Some(OcsfSeverity::Informational),
        _ => None,
    }
}

/// `FORTIGATE_PREFILTER_GROUPS`: (requires, any of).
pub fn fortigate_prefilter_groups() -> Vec<(String, Vec<String>)> {
    let mut words: Vec<String> = vec!["type=\"utm".to_owned(), "type=utm".to_owned()];

    for action in FORTIGATE_BLOCK_ACTIONS {
        words.push(format!("action=\"{action}"));
        words.push(format!("action={action}"));
    }

    words.extend(SIGN_IN_WORDS.iter().map(|word| (*word).to_owned()));
    words.push("cfgpath=".to_owned());

    vec![("logid=".to_owned(), words)]
}

fn is_key_character(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// `readFortiGatePairs`: a line's pairs, keys lower case, the first value of a key kept.
pub fn read_fortigate_pairs(body: &str) -> Vec<(String, String)> {
    let text = body;
    let bytes = text.as_bytes();
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut index = 0;

    while index < bytes.len() && pairs.len() < MAX_PAIRS {
        if index > 0 && bytes[index - 1] != b' ' {
            index += 1;
            continue;
        }

        let mut end = index;

        while end < bytes.len() && is_key_character(bytes[end]) {
            end += 1;
        }

        if end == index || end - index > MAX_KEY_LENGTH || bytes.get(end) != Some(&b'=') {
            index = end.max(index + 1);
            continue;
        }

        let key = text[index..end].to_lowercase();
        let mut value_start = end + 1;
        let mut value = String::new();

        if bytes.get(value_start) == Some(&b'"') {
            value_start += 1;
            let mut characters = text[value_start..].char_indices().peekable();
            let mut close = text.len();

            while let Some((offset, character)) = characters.next() {
                if character == '\\' {
                    if let Some((_, next)) = characters.next() {
                        value.push(next);
                        continue;
                    }

                    value.push(character);
                    continue;
                }

                if character == '"' {
                    close = value_start + offset;
                    break;
                }

                value.push(character);
            }

            index = close + 1;
        } else {
            let value_end = text[value_start..]
                .find(' ')
                .map_or(text.len(), |offset| value_start + offset);
            value = text[value_start..value_end].to_owned();
            index = value_end;
        }

        // Node keeps a key's first value (`pairs[key] === undefined`), which a key an object
        // already has - `constructor` - never is.
        if key != "__proto__"
            && key != "constructor"
            && !pairs.iter().any(|(existing, _)| *existing == key)
        {
            pairs.push((key, cut_text(js_trim(&value), MAX_VALUE_LENGTH)));
        }
    }

    pairs
}

/// A pair's value by its key; empty when the line has none.
pub fn read_pair<'a>(pairs: &'a [(String, String)], key: &str) -> &'a str {
    pairs
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
        .unwrap_or("")
}

/// `readFortiGateRecord`: a FortiGate line's pairs, when it is one.
pub fn read_fortigate_record(body: &str) -> Option<Vec<(String, String)>> {
    if !body.contains("logid=") || !body.contains("type=") {
        return None;
    }

    let pairs = read_fortigate_pairs(body);

    (!read_pair(&pairs, "logid").is_empty()
        && !read_pair(&pairs, "type").is_empty()
        && (!read_pair(&pairs, "devid").is_empty() || !read_pair(&pairs, "devname").is_empty()))
    .then_some(pairs)
}

/// Why a record is a security event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FortiGateReason {
    /// A threat found.
    Threat,
    /// Something blocked.
    Blocked,
    /// A sign-in.
    SignIn,
    /// A configuration change.
    ConfigChange,
}

fn holds_any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

fn read_fortigate_time(pairs: &[(String, String)]) -> Option<DateTime<Utc>> {
    let event_time = read_pair(pairs, "eventtime");

    if (9..=19).contains(&event_time.len()) && event_time.bytes().all(|byte| byte.is_ascii_digit())
    {
        return parse_event_time(Some(&JsValue::String(event_time.to_owned())));
    }

    let date = read_pair(pairs, "date");
    let time = read_pair(pairs, "time");
    let zone = js_trim(read_pair(pairs, "tz"));

    if js_len(date) != 10 || js_len(time) < 8 {
        return None;
    }

    let offset = if js_len(zone) == 5 && (zone.starts_with('+') || zone.starts_with('-')) {
        let hours = js_prefix(zone, 3);

        format!("{hours}:{}", &zone[hours.len()..])
    } else {
        "Z".to_owned()
    };

    parse_event_time(Some(&JsValue::String(format!(
        "{date}T{}{offset}",
        js_prefix(time, 8)
    ))))
}

/// `FortiGateLogParser.read`.
pub fn read(line: &SecurityLogLine) -> Option<(Vec<(String, String)>, FortiGateReason)> {
    let pairs = read_fortigate_record(&line.body)?;
    let log_type = js_lower(read_pair(&pairs, "type"));
    let subtype = js_lower(read_pair(&pairs, "subtype"));
    let action = js_lower(read_pair(&pairs, "action"));
    let lower_line = js_lower(&line.body);
    let written = |marker: &str| lower_line.contains(marker);
    let is_blocked = FORTIGATE_BLOCK_ACTIONS.contains(&action.as_str())
        && (written(&format!("action=\"{action}")) || written(&format!("action={action}")));

    if log_type == "utm" && (written("type=\"utm") || written("type=utm")) {
        if FORTIGATE_THREAT_SUBTYPES.contains(&subtype.as_str()) {
            return Some((pairs, FortiGateReason::Threat));
        }

        return is_blocked.then_some((pairs, FortiGateReason::Blocked));
    }

    if log_type == "traffic" {
        return is_blocked.then_some((pairs, FortiGateReason::Blocked));
    }

    if log_type == "event" {
        let said = js_lower(&format!(
            "{} {action} {}",
            read_pair(&pairs, "logdesc"),
            read_pair(&pairs, "msg")
        ));

        if SIGN_IN_WORDS
            .iter()
            .any(|word| said.contains(word) && written(word))
            && !holds_any(&said, &SIGN_OUT_WORDS)
        {
            return Some((pairs, FortiGateReason::SignIn));
        }

        if !read_pair(&pairs, "cfgpath").is_empty()
            && CONFIG_CHANGE_ACTIONS.contains(&action.as_str())
        {
            return Some((pairs, FortiGateReason::ConfigChange));
        }
    }

    None
}

/// `FortiGateLogParser.parse`.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    match read(line) {
        Some((pairs, reason)) => vec![to_event(line, &pairs, reason)],
        None => Vec::new(),
    }
}

/// `uiAddress`: the address in a `ui` pair, `https(203.0.113.7)`.
pub fn ui_address(ui: &str) -> String {
    let Some(open) = ui.find('(') else {
        return String::new();
    };
    let Some(close) = ui[open + 1..].find(')').map(|offset| open + 1 + offset) else {
        return String::new();
    };

    if js_len(&ui[open..close]) > 64 {
        return String::new();
    }

    read_remote_ip_address(&ui[open + 1..close])
}

fn first_of(values: &[&str]) -> String {
    values
        .iter()
        .find(|value| !value.is_empty())
        .map(|value| (*value).to_owned())
        .unwrap_or_default()
}

fn to_event(
    line: &SecurityLogLine,
    pairs: &[(String, String)],
    reason: FortiGateReason,
) -> NormalizedEvent {
    let pair = |key: &str| read_pair(pairs, key).to_owned();
    let source_ip = read_remote_ip_address(&pair("srcip"));
    let destination_ip = read_ip_address(&pair("dstip"));
    let destination_port = read_port(&pair("dstport"));
    let place = if destination_ip.is_empty() {
        String::new()
    } else if destination_port != 0 {
        format!("{destination_ip}:{destination_port}")
    } else {
        destination_ip.clone()
    };
    let device = first_of(&[read_pair(pairs, "devname"), read_pair(pairs, "devid")]);
    let user = first_of(&[
        read_pair(pairs, "user"),
        read_pair(pairs, "srcuser"),
        read_pair(pairs, "unauthuser"),
    ]);
    let mut attributes = Map::new();

    for (key, value) in pairs {
        attributes.insert(format!("fortigate.{key}"), Value::String(value.clone()));
    }

    let time = read_fortigate_time(pairs);
    let new_input = |class_uid: i32, severity: OcsfSeverity| {
        let mut input =
            LogSecurityEventInput::new(line, SecurityLogFormat::FortiGate, class_uid, severity);
        input.vendor_name = FORTIGATE_VENDOR_NAME.to_owned();
        input.product_name = FORTIGATE_PRODUCT_NAME.to_owned();
        input.attributes = attributes.clone();
        input.time = time;
        input
    };
    let from_source = prefixed(" from ", &source_ip);
    let to_place = prefixed(" to ", &place);

    let input = match reason {
        FortiGateReason::Threat => {
            let name = first_of(&[
                read_pair(pairs, "attack"),
                read_pair(pairs, "virus"),
                read_pair(pairs, "signature"),
                read_pair(pairs, "msg"),
            ]);
            let name = if name.is_empty() {
                format!("FortiGate {} finding", pair("subtype"))
            } else {
                name
            };
            let severity = severity_of(&js_lower(&pair("severity")))
                .or_else(|| severity_of(&js_lower(&pair("crlevel"))))
                .or_else(|| level_of(&js_lower(&pair("level"))))
                .unwrap_or(OcsfSeverity::Medium);
            let action = pair("action");
            let mut input = new_input(DETECTION_FINDING, severity);
            input.activity_name = "Create".to_owned();
            input.status_name = {
                let status = read_action_status(&action);
                if status.is_empty() {
                    "Detected".to_owned()
                } else {
                    status
                }
            };
            input.message = format!(
                "{}{from_source}{to_place}{}",
                cut_text(&name, 300),
                if action.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", js_lower(&action))
                }
            );
            input.rule_name = name;
            input.rule_id = first_of(&[
                read_pair(pairs, "attackid"),
                read_pair(pairs, "virusid"),
                read_pair(pairs, "logid"),
            ]);
            input.principal_user = user.clone();
            input.principal_ip = source_ip.clone();
            input.target_ip = destination_ip.clone();
            input.target_port = destination_port;
            input.target_host = pair("hostname");
            input.target_resource =
                first_of(&[read_pair(pairs, "url"), read_pair(pairs, "filename")]);
            input
        }
        FortiGateReason::Blocked => {
            let is_traffic = js_lower(&pair("type")) == "traffic";
            let url = pair("url");
            let is_request = !is_traffic && (!url.is_empty() || !pair("hostname").is_empty());
            let policy = first_of(&[read_pair(pairs, "policyname"), read_pair(pairs, "policyid")]);
            let what = if is_traffic {
                let what = first_of(&[read_pair(pairs, "service"), read_pair(pairs, "app")]);
                if what.is_empty() {
                    "Connection".to_owned()
                } else {
                    what
                }
            } else {
                first_of(&[
                    read_pair(pairs, "catdesc"),
                    read_pair(pairs, "app"),
                    read_pair(pairs, "subtype"),
                ])
            };
            let mut input = new_input(
                if is_request {
                    HTTP_ACTIVITY
                } else {
                    NETWORK_ACTIVITY
                },
                OcsfSeverity::Low,
            );
            input.activity_name = if is_request { "Request" } else { "Refuse" }.to_owned();
            input.status_name = "Blocked".to_owned();
            input.message = if is_request {
                let to = cut_text(&format!("{}{url}", pair("hostname")), 300);
                format!(
                    "Request to {} blocked{from_source}{}",
                    if to.is_empty() { place.clone() } else { to },
                    if what.is_empty() {
                        String::new()
                    } else {
                        format!(" ({what})")
                    }
                )
            } else {
                let action = js_lower(&pair("action"));
                format!(
                    "{what}{from_source}{to_place} blocked ({}{})",
                    if action.is_empty() {
                        "deny"
                    } else {
                        action.as_str()
                    },
                    prefixed(", policy ", &policy)
                )
            };
            input.principal_user = user.clone();
            input.principal_ip = source_ip.clone();
            input.target_ip = destination_ip.clone();
            input.target_port = destination_port;
            input.target_host = pair("hostname");
            input.target_resource = if is_request { url } else { policy };
            input
        }
        FortiGateReason::SignIn => {
            let said = js_lower(&format!(
                "{} {} {} {}",
                pair("logdesc"),
                pair("action"),
                pair("status"),
                pair("msg")
            ));
            let status = js_lower(&pair("status"));
            let failed =
                status == "failed" || status == "failure" || holds_any(&said, &FAILED_WORDS);
            let ip = pick_address(&[
                source_ip.clone(),
                read_remote_ip_address(&pair("remip")),
                ui_address(&pair("ui")),
            ]);
            let what = if pair("logdesc").is_empty() {
                "Sign-in".to_owned()
            } else {
                pair("logdesc")
            };
            let mut input = new_input(
                AUTHENTICATION,
                if failed {
                    OcsfSeverity::Low
                } else {
                    OcsfSeverity::Informational
                },
            );
            input.activity_name = "Logon".to_owned();
            input.status_name = if failed { "Failure" } else { "Success" }.to_owned();
            input.message = format!(
                "{}{}{}{}{}",
                cut_text(&what, 200),
                prefixed(" for ", &user),
                prefixed(" from ", &ip),
                prefixed(" on ", &device),
                if failed && !pair("reason").is_empty() {
                    format!(": {}", cut_text(&pair("reason"), 200))
                } else {
                    String::new()
                }
            );
            input.principal_user = user.clone();
            input.principal_ip = ip;
            input.target_host = device.clone();
            input
        }
        FortiGateReason::ConfigChange => {
            let ip = ui_address(&pair("ui"));
            let path = [pair("cfgpath"), pair("cfgobj")]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let action = pair("action");
            let mut input = new_input(API_ACTIVITY, OcsfSeverity::Informational);
            input.activity_name = cut_text(
                if action.is_empty() {
                    "Edit"
                } else {
                    action.as_str()
                },
                64,
            );
            input.status_name = "Success".to_owned();
            input.message = format!(
                "{} {} {}{}{}",
                if user.is_empty() {
                    "An administrator"
                } else {
                    user.as_str()
                },
                if action.is_empty() {
                    "changed".to_owned()
                } else {
                    js_lower(&action)
                },
                {
                    let cut = cut_text(&path, 300);
                    if cut.is_empty() {
                        "the configuration".to_owned()
                    } else {
                        cut
                    }
                },
                prefixed(" from ", &ip),
                prefixed(" on ", &device)
            );
            input.principal_user = user.clone();
            input.principal_ip = ip;
            input.target_host = device.clone();
            input.target_resource = path;
            input
        }
    };

    build_log_security_event(input)
}
