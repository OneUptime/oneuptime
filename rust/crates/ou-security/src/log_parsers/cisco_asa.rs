//! Cisco ASA's and Firepower Threat Defense's own syslog (`CiscoAsaLogParser.ts`):
//! `%ASA-<level>-<id>: <text>`, read by the message ids that are security records - a
//! connection an access list denied, an attack the firewall dropped, a threat-detection or
//! botnet-filter finding, an AAA or management sign-in, a command an administrator ran, and a
//! privilege level changed. Every other message stays a log.

use serde_json::{Map, Value};

use super::format::SecurityLogFormat;
use super::js::{byte_offset_of_units, js_len, js_lower, js_lower_index_of, js_trim};
use super::log_line::{
    build_log_security_event, cut_text, pick_address, prefixed, read_ip_address,
    read_ip_address_only, read_port, read_remote_ip_address, LogSecurityEventInput,
    SecurityLogLine,
};
use super::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;

/// The vendor every ASA and FTD event names.
pub const CISCO_VENDOR_NAME: &str = "Cisco";
/// The product an `%ASA-` message names.
pub const CISCO_ASA_PRODUCT_NAME: &str = "Cisco ASA";
/// The product an `%FTD-` message names.
pub const CISCO_FTD_PRODUCT_NAME: &str = "Cisco Firepower Threat Defense";

const AUTHENTICATION: i32 = 3002;
const USER_ACCESS_MANAGEMENT: i32 = 3005;
const DETECTION_FINDING: i32 = 2004;
const NETWORK_ACTIVITY: i32 = 4001;
const API_ACTIVITY: i32 = 6003;
const MAX_TEXT_LENGTH: usize = 4096;
const MAX_TOKEN_LENGTH: usize = 128;

/// What a message id is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CiscoAsaKind {
    /// A connection an access list denied.
    Denied,
    /// An attack the firewall dropped.
    Attack,
    /// A threat-detection, botnet-filter or IPS finding.
    Finding,
    /// An AAA, VPN or management sign-in.
    SignIn,
    /// A command an administrator ran.
    Command,
    /// A privilege level changed.
    Privilege,
}

impl CiscoAsaKind {
    /// The kind's name in Node.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Denied => "denied",
            Self::Attack => "attack",
            Self::Finding => "finding",
            Self::SignIn => "sign-in",
            Self::Command => "command",
            Self::Privilege => "privilege",
        }
    }
}

const PREFIXES: [(&str, &str); 2] = [
    ("%ASA-", CISCO_ASA_PRODUCT_NAME),
    ("%FTD-", CISCO_FTD_PRODUCT_NAME),
];

/// The message ids read, but the IPS range ([`IPS_MESSAGE_IDS`]).
const MESSAGES: [(&str, CiscoAsaKind); 35] = [
    ("106001", CiscoAsaKind::Denied),
    ("106006", CiscoAsaKind::Denied),
    ("106007", CiscoAsaKind::Denied),
    ("106014", CiscoAsaKind::Denied),
    ("106023", CiscoAsaKind::Denied),
    ("106100", CiscoAsaKind::Denied),
    ("710003", CiscoAsaKind::Denied),
    ("106016", CiscoAsaKind::Attack),
    ("106017", CiscoAsaKind::Attack),
    ("106020", CiscoAsaKind::Attack),
    ("106021", CiscoAsaKind::Attack),
    ("733100", CiscoAsaKind::Finding),
    ("733101", CiscoAsaKind::Finding),
    ("733102", CiscoAsaKind::Finding),
    ("733104", CiscoAsaKind::Finding),
    ("733105", CiscoAsaKind::Finding),
    ("338001", CiscoAsaKind::Finding),
    ("338002", CiscoAsaKind::Finding),
    ("338003", CiscoAsaKind::Finding),
    ("338004", CiscoAsaKind::Finding),
    ("338005", CiscoAsaKind::Finding),
    ("338006", CiscoAsaKind::Finding),
    ("338007", CiscoAsaKind::Finding),
    ("338008", CiscoAsaKind::Finding),
    ("113004", CiscoAsaKind::SignIn),
    ("113005", CiscoAsaKind::SignIn),
    ("113015", CiscoAsaKind::SignIn),
    ("113039", CiscoAsaKind::SignIn),
    ("605004", CiscoAsaKind::SignIn),
    ("605005", CiscoAsaKind::SignIn),
    ("611101", CiscoAsaKind::SignIn),
    ("611102", CiscoAsaKind::SignIn),
    ("111008", CiscoAsaKind::Command),
    ("111010", CiscoAsaKind::Command),
    ("502103", CiscoAsaKind::Privilege),
];

/// The IPS messages, 400000 to 400050: each a finding.
const IPS_MESSAGE_IDS: std::ops::RangeInclusive<u32> = 400_000..=400_050;

/// `CISCO_ASA_MESSAGES.get(id)`: what a message id is, for the ids read.
pub fn cisco_asa_kind(id: &str) -> Option<CiscoAsaKind> {
    if id.len() == 6 && id.bytes().all(|byte| byte.is_ascii_digit()) {
        if let Ok(number) = id.parse::<u32>() {
            if IPS_MESSAGE_IDS.contains(&number) {
                return Some(CiscoAsaKind::Finding);
            }
        }
    }

    MESSAGES
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(_, kind)| *kind)
}

/// `CISCO_ASA_MESSAGES`' ids, as JavaScript lists them (a numeric key's order: ascending).
pub fn cisco_asa_message_ids() -> Vec<String> {
    let mut ids: Vec<String> = MESSAGES
        .iter()
        .map(|(id, _)| (*id).to_owned())
        .chain(IPS_MESSAGE_IDS.map(|id| id.to_string()))
        .collect();

    ids.sort();
    ids
}

fn attack_words(id: &str) -> Option<&'static str> {
    match id {
        "106016" => Some("a spoofed packet"),
        "106017" => Some("a land attack"),
        "106020" => Some("a teardrop attack"),
        "106021" => Some("a packet that failed its reverse path check"),
        _ => None,
    }
}

const SUCCESSFUL_SIGN_INS: [&str; 4] = ["113004", "113039", "605005", "611101"];
const DENIED_ONLY_MESSAGE_ID: &str = "106100";
const DENIED_WORD: &str = " denied ";

/// `CISCO_ASA_PREFILTER_GROUPS`: (requires, any of).
pub fn cisco_asa_prefilter_groups() -> Vec<(String, Vec<String>)> {
    let ids: Vec<String> = cisco_asa_message_ids()
        .into_iter()
        .filter(|id| id != DENIED_ONLY_MESSAGE_ID)
        .map(|id| format!("-{id}:"))
        .collect();
    let mut groups: Vec<(String, Vec<String>)> = PREFIXES
        .iter()
        .map(|(marker, _)| (js_lower(marker), ids.clone()))
        .collect();

    groups.push((
        format!("-{DENIED_ONLY_MESSAGE_ID}:"),
        vec![DENIED_WORD.to_owned()],
    ));
    groups
}

const LEVEL_SEVERITIES: [OcsfSeverity; 8] = [
    OcsfSeverity::Critical,
    OcsfSeverity::Critical,
    OcsfSeverity::High,
    OcsfSeverity::Medium,
    OcsfSeverity::Medium,
    OcsfSeverity::Low,
    OcsfSeverity::Low,
    OcsfSeverity::Informational,
];

fn threat_level(value: &str) -> Option<OcsfSeverity> {
    match value {
        "very-high" => Some(OcsfSeverity::Critical),
        "high" => Some(OcsfSeverity::High),
        "moderate" => Some(OcsfSeverity::Medium),
        "low" => Some(OcsfSeverity::Low),
        "very-low" => Some(OcsfSeverity::Informational),
        _ => None,
    }
}

/// One ASA or FTD message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiscoAsaMessage {
    /// Cisco ASA or Cisco Firepower Threat Defense.
    pub product_name: &'static str,
    /// The syslog level, 0 to 7.
    pub level: u8,
    /// The six-digit message id.
    pub id: String,
    /// What the id is.
    pub kind: CiscoAsaKind,
    /// What follows the id.
    pub text: String,
}

/// `readCiscoAsaMessage`: the first `%ASA-` (or `%FTD-`) message of a read id in a line.
pub fn read_cisco_asa_message(body: &str) -> Option<CiscoAsaMessage> {
    let bytes = body.as_bytes();

    for (marker, product_name) in PREFIXES {
        let Some(at) = body.find(marker) else {
            continue;
        };
        let level_at = at + marker.len();
        let Some(level) = bytes.get(level_at).filter(|byte| byte.is_ascii_digit()) else {
            continue;
        };

        if bytes.get(level_at + 1) != Some(&b'-') {
            continue;
        }

        let id_start = level_at + 2;
        let Some(colon) = body[id_start..].find(':').map(|offset| id_start + offset) else {
            continue;
        };

        if colon - id_start != 6 {
            continue;
        }

        let id = &body[id_start..colon];

        if !id.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }

        let Some(kind) = cisco_asa_kind(id) else {
            continue;
        };

        return Some(CiscoAsaMessage {
            product_name,
            level: level - b'0',
            id: id.to_owned(),
            kind,
            text: cut_text(js_trim(&body[colon + 1..]), MAX_TEXT_LENGTH),
        });
    }

    None
}

fn word_at(text: &str, from: usize) -> &str {
    if from >= text.len() {
        return "";
    }

    let Some(rest) = text.get(from..) else {
        return "";
    };
    let word = rest.find(' ').map_or(rest, |end| &rest[..end]);

    if js_len(word) > MAX_TOKEN_LENGTH {
        ""
    } else {
        word
    }
}

fn word_after<'a>(text: &'a str, marker: &str) -> &'a str {
    text.find(marker)
        .map_or("", |at| word_at(text, at + marker.len()))
}

/// An end of a connection: `outside:203.0.113.7/51234`, `inside/10.0.0.5(443)`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AsaEndpoint {
    /// The interface.
    pub interface: String,
    /// The address.
    pub ip: String,
    /// The port, 0 when none.
    pub port: i32,
}

/// `readAsaEndpoint`.
pub fn read_asa_endpoint(token: &str) -> AsaEndpoint {
    let mut value = js_trim(token);

    while value.ends_with(',') || value.ends_with('.') {
        value = &value[..value.len() - 1];
    }

    if value.starts_with('(') && value.ends_with(')') {
        value = &value[1..value.len() - 1];
    }

    if let (Some(slash), Some(paren)) = (value.find('/'), value.find('(')) {
        if slash < paren && value.ends_with(')') {
            let address = read_address_and_port(&value[slash + 1..]);

            return AsaEndpoint {
                interface: value[..slash].to_owned(),
                ..address
            };
        }
    }

    let bare = read_address_and_port(value);

    if !bare.ip.is_empty() {
        return bare;
    }

    if let Some(colon) = value.find(':').filter(|colon| *colon > 0) {
        let address = read_address_and_port(&value[colon + 1..]);

        if !address.ip.is_empty() {
            return AsaEndpoint {
                interface: value[..colon].to_owned(),
                ..address
            };
        }
    }

    bare
}

fn read_address_and_port(text: &str) -> AsaEndpoint {
    let mut value = text;
    let mut port = 0;

    match value.find('(') {
        Some(open) if value.ends_with(')') => {
            port = read_port(&value[open + 1..value.len() - 1]);
            value = &value[..open];
        }
        _ => {
            if let Some(last_slash) = value.rfind('/') {
                port = read_port(&value[last_slash + 1..]);
                value = &value[..last_slash];
            }
        }
    }

    AsaEndpoint {
        interface: String::new(),
        ip: read_ip_address(value),
        port,
    }
}

/// `afterLabel`: what follows a label (found in any case), up to ` :`, `,` or ` ;`.
fn after_label(text: &str, label: &str) -> String {
    let Some(at) = js_lower_index_of(text, &js_lower(label)) else {
        return String::new();
    };
    let start = byte_offset_of_units(text, at + js_len(label));
    let rest = text.get(start..).unwrap_or("");
    let end = [" :", ",", " ;"]
        .iter()
        .filter_map(|separator| rest.find(separator))
        .min()
        .unwrap_or(rest.len());
    let value = js_trim(&rest[..end]);

    if js_len(value) > MAX_TOKEN_LENGTH {
        String::new()
    } else {
        value.to_owned()
    }
}

/// `bracketed`: what is between `<word> <` and `>`.
fn bracketed(text: &str, word: &str) -> String {
    let Some(at) = text.find(&format!("{word} <")) else {
        return String::new();
    };
    let start = at + word.len() + 2;

    match text[start..].find('>') {
        Some(offset) if js_len(&text[start..start + offset]) <= MAX_TOKEN_LENGTH => {
            text[start..start + offset].to_owned()
        }
        _ => String::new(),
    }
}

/// `quotedAfter`: the quoted text after a marker, or the word after it.
fn quoted_after(text: &str, marker: &str) -> String {
    let Some(at) = text.find(marker) else {
        return String::new();
    };
    let after = at + marker.len();

    match text[after..].chars().next() {
        Some(quote @ ('\'' | '"')) => {
            let start = after + 1;

            match text[start..].find(quote) {
                Some(offset) if js_len(&text[start..start + offset]) <= 1000 => {
                    text[start..start + offset].to_owned()
                }
                _ => String::new(),
            }
        }
        _ => word_at(text, after).to_owned(),
    }
}

struct ConnectionParts {
    protocol: String,
    source: AsaEndpoint,
    destination: AsaEndpoint,
    acl: String,
}

/// `readThreatDetectionName`: a threat-detection message's name.
pub fn read_threat_detection_name(id: &str, text: &str) -> String {
    match id {
        "733101" => format!(
            "Threat detection: {} {}",
            if js_lower(word_at(text, 0)) == "subnet" {
                "subnet"
            } else {
                "host"
            },
            if text.contains(" is targeted") {
                "is targeted"
            } else {
                "is attacking"
            }
        ),
        "733102" => "Threat detection: host added to the shun list".to_owned(),
        "733104" => "Threat detection: TCP Intercept SYN flood, average rate exceeded".to_owned(),
        "733105" => "Threat detection: TCP Intercept SYN flood, burst rate exceeded".to_owned(),
        _ => {
            let head = text.find(". ").map_or(text, |end| &text[..end]);

            format!("Threat detection: {}", cut_text(head, 120))
        }
    }
}

fn first_of(values: &[&str]) -> String {
    values
        .iter()
        .find(|value| !value.is_empty())
        .map(|value| (*value).to_owned())
        .unwrap_or_default()
}

fn read_connection(message: &CiscoAsaMessage) -> ConnectionParts {
    let text = message.text.as_str();
    let mut parts = ConnectionParts {
        protocol: String::new(),
        source: AsaEndpoint::default(),
        destination: AsaEndpoint::default(),
        acl: String::new(),
    };

    match message.id.as_str() {
        "106023" | "106014" => {
            parts.protocol =
                first_of(&[word_after(text, "Deny inbound "), word_after(text, "Deny ")]);
            parts.source = read_asa_endpoint(word_after(text, " src "));
            parts.destination = read_asa_endpoint(word_after(text, " dst "));
            parts.acl = quoted_after(text, "access-group ");
        }
        "106100" => {
            parts.acl = word_after(text, "access-list ").to_owned();
            parts.protocol = word_after(text, " denied ").to_owned();

            if let Some(arrow) = text.find(" -> ") {
                let source_start = text[..arrow].rfind(' ').map_or(0, |space| space + 1);

                if source_start > 0 {
                    parts.source = read_asa_endpoint(&text[source_start..arrow]);
                    parts.destination = read_asa_endpoint(word_at(text, arrow + 4));
                }
            }
        }
        _ => {
            parts.protocol = first_of(&[
                word_after(text, "Deny inbound "),
                word_after(text, "Inbound "),
                word_after(text, "Deny "),
            ]);
            parts.source = read_asa_endpoint(&first_of(&[
                word_after(text, " from "),
                word_after(text, "from "),
            ]));

            let from_at = text.find(" from ").unwrap_or(0);

            if let Some(to_at) = text[from_at..].find(" to ").map(|offset| from_at + offset) {
                parts.destination = read_asa_endpoint(word_at(text, to_at + 4));
            }

            if js_lower(text).contains("access denied by acl") {
                parts.protocol = word_at(text, 0).to_owned();
            }
        }
    }

    parts
}

/// `CiscoAsaLogParser.read`: the line's message, when it is a security record.
pub fn read(line: &SecurityLogLine) -> Option<CiscoAsaMessage> {
    let message = read_cisco_asa_message(&line.body)?;

    if message.id == DENIED_ONLY_MESSAGE_ID && !js_lower(&line.body).contains(DENIED_WORD) {
        return None;
    }

    Some(message)
}

/// `CiscoAsaLogParser.parse`.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    match read(line) {
        Some(message) => vec![to_event(line, &message)],
        None => Vec::new(),
    }
}

fn place_of(ip: &str, port: i32) -> String {
    if ip.is_empty() {
        String::new()
    } else if port != 0 {
        format!("{ip}:{port}")
    } else {
        ip.to_owned()
    }
}

fn to_event(line: &SecurityLogLine, message: &CiscoAsaMessage) -> NormalizedEvent {
    let text = message.text.as_str();
    let mut attributes = Map::new();

    attributes.insert(
        "asa.message_id".to_owned(),
        Value::String(message.id.clone()),
    );
    attributes.insert(
        "asa.severity".to_owned(),
        Value::String(message.level.to_string()),
    );
    attributes.insert("asa.message".to_owned(), Value::String(text.to_owned()));

    let device = if message.product_name == CISCO_FTD_PRODUCT_NAME {
        "FTD"
    } else {
        "ASA"
    };
    let new_input = |class_uid: i32, severity: OcsfSeverity, attributes: Map<String, Value>| {
        let mut input =
            LogSecurityEventInput::new(line, SecurityLogFormat::CiscoAsa, class_uid, severity);
        input.vendor_name = CISCO_VENDOR_NAME.to_owned();
        input.product_name = message.product_name.to_owned();
        input.rule_id = message.id.clone();
        input.attributes = attributes;
        input
    };

    let input = match message.kind {
        CiscoAsaKind::Denied | CiscoAsaKind::Attack => {
            let connection = read_connection(message);
            let source_ip = read_remote_ip_address(&connection.source.ip);
            let destination_ip = connection.destination.ip.clone();
            let place = place_of(&destination_ip, connection.destination.port);
            let is_attack = message.kind == CiscoAsaKind::Attack;

            if !connection.protocol.is_empty() {
                attributes.insert(
                    "asa.protocol".to_owned(),
                    Value::String(connection.protocol.clone()),
                );
            }

            if !connection.acl.is_empty() {
                attributes.insert("asa.acl".to_owned(), Value::String(connection.acl.clone()));
            }

            for (key, endpoint) in [
                ("src", &connection.source),
                ("dst", &connection.destination),
            ] {
                if !endpoint.interface.is_empty() {
                    attributes.insert(
                        format!("asa.{key}_interface"),
                        Value::String(endpoint.interface.clone()),
                    );
                }

                if !read_ip_address_only(&endpoint.ip).is_empty() {
                    attributes.insert(format!("asa.{key}_ip"), Value::String(endpoint.ip.clone()));
                }

                if endpoint.port != 0 {
                    attributes.insert(
                        format!("asa.{key}_port"),
                        Value::String(endpoint.port.to_string()),
                    );
                }
            }

            let mut input = new_input(
                NETWORK_ACTIVITY,
                if is_attack {
                    OcsfSeverity::Medium
                } else {
                    OcsfSeverity::Low
                },
                attributes,
            );
            input.activity_name = "Refuse".to_owned();
            input.status_name = "Blocked".to_owned();
            input.message = if is_attack {
                format!(
                    "The {device} denied {}{}{}",
                    attack_words(&message.id).unwrap_or("an attack"),
                    prefixed(" from ", &source_ip),
                    prefixed(" to ", &place)
                )
            } else {
                format!(
                    "{}{}{} denied{}",
                    if connection.protocol.is_empty() {
                        "Connection".to_owned()
                    } else {
                        format!("{} connection", connection.protocol.to_uppercase())
                    },
                    prefixed(" from ", &source_ip),
                    prefixed(" to ", &place),
                    prefixed(" by ", &connection.acl)
                )
            };
            input.rule_name = connection.acl.clone();
            input.principal_ip = source_ip;
            input.target_ip = destination_ip;
            input.target_port = connection.destination.port;
            input.target_resource = connection.acl;
            input
        }
        CiscoAsaKind::Finding => {
            let is_botnet = message.id.starts_with("338");
            let is_ips = message.id.starts_with("4000");
            let level = js_lower(&after_label(text, "threat-level: "));
            let severity = is_botnet
                .then(|| threat_level(&level))
                .flatten()
                .or_else(|| LEVEL_SEVERITIES.get(usize::from(message.level)).copied())
                .unwrap_or(OcsfSeverity::Medium);
            let from = read_asa_endpoint(word_after(text, " from "));
            let to = read_asa_endpoint(word_after(text, " to "));
            let is_targeted = message.id == "733101" && text.contains(" is targeted");
            let named = read_remote_ip_address(&first_of(&[
                word_after(text, "Host "),
                word_after(text, "Subnet "),
                word_after(text, "adds host "),
            ]));
            let attacker = pick_address(&[
                read_remote_ip_address(&from.ip),
                if is_targeted {
                    String::new()
                } else {
                    named.clone()
                },
            ]);
            let target = if !to.ip.is_empty() || !is_targeted {
                to
            } else {
                AsaEndpoint {
                    interface: String::new(),
                    ip: named,
                    port: 0,
                }
            };
            let name = if is_ips {
                let head = match text.find(" from ") {
                    Some(at) if at > 0 => &text[..at],
                    _ => text,
                };

                cut_text(head, 120)
            } else if is_botnet {
                let category = after_label(text, "category: ");

                format!(
                    "Botnet traffic filter: {}",
                    if category.is_empty() {
                        "blacklisted traffic"
                    } else {
                        category.as_str()
                    }
                )
            } else {
                read_threat_detection_name(&message.id, text)
            };
            let lower_text = js_lower(text);
            let dropped = lower_text.contains("dropped") || lower_text.contains("shun");

            if !level.is_empty() {
                attributes.insert("asa.threat_level".to_owned(), Value::String(level));
            }

            let mut input = new_input(DETECTION_FINDING, severity, attributes);
            input.activity_name = "Create".to_owned();
            input.status_name = if dropped { "Blocked" } else { "Detected" }.to_owned();
            input.message = format!(
                "{name}{}{}",
                prefixed(" from ", &attacker),
                prefixed(" to ", &place_of(&target.ip, target.port))
            );
            input.rule_name = name;
            input.principal_ip = attacker;
            input.target_ip = target.ip;
            input.target_port = target.port;
            input
        }
        CiscoAsaKind::SignIn => {
            let failed = !SUCCESSFUL_SIGN_INS.contains(&message.id.as_str());
            let mut user = [
                quoted_after(text, "for user "),
                after_label(text, "user = "),
                after_label(text, "Uname: "),
                bracketed(text, "User"),
            ]
            .into_iter()
            .find(|value| !value.is_empty())
            .unwrap_or_default();

            if user.starts_with('*') {
                user = String::new();
            }

            let ip = read_remote_ip_address(
                &[
                    read_asa_endpoint(word_after(text, "from ")).ip,
                    after_label(text, "user IP = "),
                    after_label(text, "IP address: "),
                    bracketed(text, "IP"),
                ]
                .into_iter()
                .find(|value| !value.is_empty())
                .unwrap_or_default(),
            );
            let reason = after_label(text, "reason = ");
            let how = if message.id == "113039" {
                "AnyConnect"
            } else if message.id.starts_with("113") {
                "AAA"
            } else {
                "management"
            };

            if !user.is_empty() {
                attributes.insert("asa.user".to_owned(), Value::String(user.clone()));
            }

            let mut input = new_input(
                AUTHENTICATION,
                if failed {
                    OcsfSeverity::Low
                } else {
                    OcsfSeverity::Informational
                },
                attributes,
            );
            input.activity_name = "Logon".to_owned();
            input.status_name = if failed { "Failure" } else { "Success" }.to_owned();
            input.message = format!(
                "{}{}{} on the {device}{}",
                if failed {
                    format!("Failed {how} sign-in")
                } else if how == "management" {
                    "Management sign-in".to_owned()
                } else {
                    format!("{how} sign-in")
                },
                prefixed(" for ", &user),
                prefixed(" from ", &ip),
                if failed {
                    prefixed(": ", &reason)
                } else {
                    String::new()
                }
            );
            input.principal_user = user;
            input.principal_ip = ip;
            input
        }
        CiscoAsaKind::Command => {
            let user = quoted_after(text, "User ");
            let command = [
                quoted_after(text, "executed the "),
                quoted_after(text, "executed "),
            ]
            .into_iter()
            .find(|value| !value.is_empty())
            .unwrap_or_default();
            let ip = read_remote_ip_address(&read_asa_endpoint(word_after(text, "from IP ")).ip);

            if !user.is_empty() {
                attributes.insert("asa.user".to_owned(), Value::String(user.clone()));
            }

            if !command.is_empty() {
                attributes.insert("asa.command".to_owned(), Value::String(command.clone()));
            }

            let mut input = new_input(API_ACTIVITY, OcsfSeverity::Informational, attributes);
            input.activity_name = "Execute".to_owned();
            input.status_name = "Success".to_owned();
            input.message = format!(
                "{} ran {} on the {device}{}",
                if user.is_empty() {
                    "An administrator"
                } else {
                    user.as_str()
                },
                if command.is_empty() {
                    "a command".to_owned()
                } else {
                    format!("'{}'", cut_text(&command, 300))
                },
                prefixed(" from ", &ip)
            );
            input.principal_user = user;
            input.principal_ip = ip;
            input.target_resource = command;
            input
        }
        CiscoAsaKind::Privilege => {
            let label = after_label(text, "Uname: ");
            let user = label.split(' ').next().unwrap_or("").to_owned();
            let to = word_after(text, "To: ").to_owned();

            if !user.is_empty() {
                attributes.insert("asa.user".to_owned(), Value::String(user.clone()));
            }

            let mut input = new_input(
                USER_ACCESS_MANAGEMENT,
                if to == "15" {
                    OcsfSeverity::Low
                } else {
                    OcsfSeverity::Informational
                },
                attributes,
            );
            input.activity_name = "Assign Privileges".to_owned();
            input.status_name = "Success".to_owned();
            input.message = format!(
                "{}'s privilege level on the {device} changed{}",
                if user.is_empty() {
                    "An administrator"
                } else {
                    user.as_str()
                },
                prefixed(" to ", &to)
            );
            input.principal_user = user.clone();
            input.target_user = user;
            input
        }
    };

    build_log_security_event(input)
}
