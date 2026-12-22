//! Palo Alto Networks PAN-OS's own syslog (`PaloAltoLogParser.ts`): its comma-separated
//! records, read by the field names of each log type - a threat it found, a connection or URL
//! it blocked, a GlobalProtect or administrator sign-in, a configuration change. An allowed
//! connection stays a log.

use serde_json::{Map, Value};

use super::format::SecurityLogFormat;
use super::js::{byte_offset_of_units, js_len, js_lower, js_lower_index_of, js_trim};
use super::log_line::{
    build_log_security_event, cut_text, prefixed, read_ip_address, read_port,
    read_remote_ip_address, LogSecurityEventInput, SecurityLogLine,
};
use super::ocsf::OcsfSeverity;
use super::security_device::read_action_status;
use crate::normalized_event::NormalizedEvent;

/// The vendor every PAN-OS event names.
pub const PALO_ALTO_VENDOR_NAME: &str = "Palo Alto Networks";
/// The product every PAN-OS event names.
pub const PALO_ALTO_PRODUCT_NAME: &str = "PAN-OS";

const AUTHENTICATION: i32 = 3002;
const DETECTION_FINDING: i32 = 2004;
const NETWORK_ACTIVITY: i32 = 4001;
const HTTP_ACTIVITY: i32 = 4002;
const API_ACTIVITY: i32 = 6003;

/// The PAN-OS log types read, in the order they are looked for.
pub const LOG_TYPES: [&str; 5] = ["THREAT", "TRAFFIC", "GLOBALPROTECT", "SYSTEM", "CONFIG"];

const COMMON_START: [&str; 7] = [
    "",
    "receive_time",
    "serial",
    "type",
    "subtype",
    "",
    "time_generated",
];

const SESSION_FIELDS: [&str; 24] = [
    "src",
    "dst",
    "natsrc",
    "natdst",
    "rule",
    "srcuser",
    "dstuser",
    "app",
    "vsys",
    "from",
    "to",
    "inbound_if",
    "outbound_if",
    "logset",
    "",
    "sessionid",
    "repeatcnt",
    "sport",
    "dport",
    "natsport",
    "natdport",
    "flags",
    "proto",
    "action",
];

/// `PALO_ALTO_FIELDS`: the field names of a log type, in its order.
pub fn palo_alto_fields(log_type: &str) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = COMMON_START.to_vec();

    match log_type {
        "TRAFFIC" => {
            names.extend(SESSION_FIELDS);
            names.extend([
                "bytes",
                "bytes_sent",
                "bytes_received",
                "packets",
                "start",
                "elapsed",
                "category",
                "",
                "seqno",
                "actionflags",
                "srcloc",
                "dstloc",
                "",
                "pkts_sent",
                "pkts_received",
                "session_end_reason",
            ]);
        }
        "THREAT" => {
            names.extend(SESSION_FIELDS);
            names.extend([
                "misc",
                "threatid",
                "category",
                "severity",
                "direction",
                "seqno",
                "actionflags",
                "srcloc",
                "dstloc",
                "",
                "contenttype",
                "pcap_id",
                "filedigest",
                "cloud",
                "url_idx",
                "user_agent",
                "filetype",
                "xff",
                "referer",
                "sender",
                "subject",
                "recipient",
                "reportid",
            ]);
        }
        "GLOBALPROTECT" => names.extend([
            "vsys",
            "eventid",
            "stage",
            "auth_method",
            "tunnel_type",
            "srcuser",
            "srcregion",
            "machinename",
            "public_ip",
            "public_ipv6",
            "private_ip",
            "private_ipv6",
            "hostid",
            "serialnumber",
            "client_ver",
            "client_os",
            "client_os_ver",
            "repeatcnt",
            "reason",
            "error",
            "opaque",
            "status",
            "location",
            "login_duration",
            "connect_method",
            "error_code",
            "portal",
            "seqno",
        ]),
        "SYSTEM" => names.extend([
            "vsys", "eventid", "object", "", "", "module", "severity", "opaque", "seqno",
        ]),
        "CONFIG" => names.extend([
            "host",
            "vsys",
            "cmd",
            "admin",
            "client",
            "result",
            "path",
            "before_change_detail",
            "after_change_detail",
            "seqno",
        ]),
        _ => return Vec::new(),
    }

    names
}

const MAX_FIELDS: usize = 160;
const MAX_FIELD_LENGTH: usize = 1000;
const MAX_FIRST_FIELD_LENGTH: usize = 8;
const RECEIVE_TIME_LENGTH: usize = 19;

/// The THREAT subtypes that are a threat found.
pub const PALO_ALTO_THREAT_SUBTYPES: [&str; 8] = [
    "virus",
    "spyware",
    "vulnerability",
    "wildfire-virus",
    "ml-virus",
    "flood",
    "scan",
    "packet",
];

const BENIGN_VERDICTS: [&str; 2] = ["benign", ""];

/// The actions that stopped something.
pub const PALO_ALTO_BLOCK_ACTIONS: [&str; 17] = [
    "deny",
    "drop",
    "drop-icmp",
    "drop icmp",
    "drop-all-packets",
    "reset-client",
    "reset-server",
    "reset-both",
    "reset client",
    "reset server",
    "reset both",
    "block-url",
    "block-continue",
    "block-override",
    "block-ip",
    "sinkhole",
    "random-drop",
];

const GLOBALPROTECT_SIGN_IN_SUFFIX: &str = "-auth";
const SYSTEM_SIGN_IN_FAILED_WORDS: [&str; 2] = ["auth-fail", "failed authentication"];
const SYSTEM_SIGN_IN_WORDS: [&str; 4] = [
    "auth-fail",
    "failed authentication",
    "auth-succ",
    "logged in via",
];
const CONFIG_RESULTS: [&str; 4] = ["submitted", "succeeded", "failed", "unauthorized"];

fn pan_severity(value: &str) -> Option<OcsfSeverity> {
    match value {
        "informational" => Some(OcsfSeverity::Informational),
        "low" => Some(OcsfSeverity::Low),
        "medium" => Some(OcsfSeverity::Medium),
        "high" => Some(OcsfSeverity::High),
        "critical" => Some(OcsfSeverity::Critical),
        _ => None,
    }
}

/// `PALO_ALTO_PREFILTER_GROUPS`: (requires, any of).
pub fn palo_alto_prefilter_groups() -> Vec<(String, Vec<String>)> {
    let blocked = || {
        PALO_ALTO_BLOCK_ACTIONS
            .iter()
            .map(|action| format!(",{action},"))
    };
    let mut threat: Vec<String> = PALO_ALTO_THREAT_SUBTYPES
        .iter()
        .map(|subtype| format!(",threat,{subtype},"))
        .collect();
    threat.push(",threat,wildfire,".to_owned());
    threat.extend(blocked());
    let mut traffic: Vec<String> = vec![",traffic,deny,".to_owned(), ",traffic,drop,".to_owned()];
    traffic.extend(blocked());

    vec![
        (",threat,".to_owned(), threat),
        (",traffic,".to_owned(), traffic),
        (
            ",globalprotect,".to_owned(),
            vec![format!("{GLOBALPROTECT_SIGN_IN_SUFFIX},")],
        ),
        (
            ",system,".to_owned(),
            SYSTEM_SIGN_IN_WORDS
                .iter()
                .map(|w| (*w).to_owned())
                .collect(),
        ),
        (
            ",config,".to_owned(),
            CONFIG_RESULTS.iter().map(|r| format!(",{r},")).collect(),
        ),
    ]
}

/// `splitPanOsFields`: a record's fields, a quoted one's doubled quote read as one.
pub fn split_pan_os_fields(record: &str) -> Vec<String> {
    let mut fields: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut characters = record.chars().peekable();

    while let Some(character) = characters.next() {
        if quoted {
            if character == '"' {
                if characters.peek() == Some(&'"') {
                    current.push('"');
                    characters.next();
                } else {
                    quoted = false;
                }
            } else {
                current.push(character);
            }

            continue;
        }

        if character == '"' && current.is_empty() {
            quoted = true;
            continue;
        }

        if character == ',' {
            fields.push(std::mem::take(&mut current));

            if fields.len() >= MAX_FIELDS {
                return fields;
            }

            continue;
        }

        current.push(character);
    }

    fields.push(current);
    fields
}

fn is_receive_time(text: &str) -> bool {
    text.len() == RECEIVE_TIME_LENGTH
        && text.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'/',
            10 => byte == b' ',
            13 | 16 => byte == b':',
            _ => byte.is_ascii_digit(),
        })
}

fn is_serial(text: &str) -> bool {
    !text.is_empty() && text.len() <= 32 && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// A PAN-OS record: its type, and its fields by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaloAltoRecord {
    /// THREAT, TRAFFIC, GLOBALPROTECT, SYSTEM or CONFIG.
    pub log_type: &'static str,
    /// Each field by its name.
    pub fields: Vec<(String, String)>,
}

impl PaloAltoRecord {
    /// A field by its PAN-OS name; empty when the record has none.
    pub fn field(&self, name: &str) -> &str {
        self.fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
            .unwrap_or("")
    }

    fn lower(&self, name: &str) -> String {
        js_lower(self.field(name))
    }
}

/// `readPaloAltoRecord`.
pub fn read_palo_alto_record(body: &str) -> Option<PaloAltoRecord> {
    let text = body;
    let bytes = text.as_bytes();

    for log_type in LOG_TYPES {
        let marker = format!(",{log_type},");
        let Some(at) = text.find(&marker) else {
            continue;
        };
        let serial_start = text[..at].rfind(',').map_or(0, |comma| comma + 1);
        let serial = &text[serial_start..at];

        if serial_start == 0 || !is_serial(serial) {
            continue;
        }

        let Some(receive_start) = (serial_start - 1)
            .checked_sub(RECEIVE_TIME_LENGTH)
            .filter(|start| *start >= 2)
        else {
            continue;
        };

        if !text
            .get(receive_start..serial_start - 1)
            .is_some_and(is_receive_time)
            || bytes[receive_start - 1] != b','
        {
            continue;
        }

        let first_end = receive_start - 1;
        let first_start = text[..=first_end]
            .rfind(' ')
            .into_iter()
            .chain(text[..=first_end].rfind(':'))
            .max()
            .map_or(0, |at| at + 1);
        let first = &text[first_start..first_end];

        if first.is_empty() || js_len(first) > MAX_FIRST_FIELD_LENGTH {
            continue;
        }

        let names = palo_alto_fields(log_type);
        let mut fields: Vec<(String, String)> = Vec::new();

        for (index, value) in split_pan_os_fields(&text[first_start..]).iter().enumerate() {
            let name = names
                .get(index)
                .map_or_else(|| format!("field_{index}"), |name| (*name).to_owned());
            let trimmed = js_trim(value);

            if name.is_empty() || trimmed.is_empty() || name == "__proto__" {
                continue;
            }

            let value = cut_text(trimmed, MAX_FIELD_LENGTH);

            match fields.iter_mut().find(|(existing, _)| *existing == name) {
                Some(entry) => entry.1 = value,
                None => fields.push((name, value)),
            }
        }

        let record = PaloAltoRecord { log_type, fields };

        if record.field("type") != log_type {
            continue;
        }

        return Some(record);
    }

    None
}

fn is_block_action(action: &str) -> bool {
    PALO_ALTO_BLOCK_ACTIONS.contains(&js_lower(js_trim(action)).as_str())
}

/// Why a record is a security event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaloAltoReason {
    /// A threat found.
    Threat,
    /// Something blocked.
    Blocked,
    /// A GlobalProtect sign-in.
    SignIn,
    /// An administrator's sign-in.
    AdminSignIn,
    /// A configuration change.
    ConfigChange,
}

/// `readPanOsThreat`: a threat id's name and its number, `Name(12345)`.
pub fn read_pan_os_threat(threat_id: &str) -> (String, String) {
    let value = js_trim(threat_id);

    if let Some(open) = value.rfind('(').filter(|open| *open > 0) {
        if value.ends_with(')') {
            let id = &value[open + 1..value.len() - 1];

            if !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()) {
                return (js_trim(&value[..open]).to_owned(), id.to_owned());
            }
        }
    }

    (value.to_owned(), String::new())
}

fn address_in_description(description: &str) -> String {
    let start = match (
        js_lower_index_of(description, "from: "),
        js_lower_index_of(description, " from "),
    ) {
        (Some(at), _) | (None, Some(at)) => byte_offset_of_units(description, at + 6),
        (None, None) => return String::new(),
    };
    let rest = description.get(start..).unwrap_or("");
    let mut units = 0;
    let mut end = 0;

    // Up to a space or a comma, at most 64 of JavaScript's characters.
    for character in rest.chars() {
        if units >= 64 || character == ' ' || character == ',' {
            break;
        }

        units += character.len_utf16();
        end += character.len_utf8();
    }

    read_remote_ip_address(rest[..end].trim_end_matches('.'))
}

fn user_in_description(description: &str) -> String {
    if let Some(at) = js_lower_index_of(description, "user '") {
        let start = byte_offset_of_units(description, at + 6);
        let rest = description.get(start..).unwrap_or("");

        if let Some(end) = rest.find('\'') {
            // JavaScript's `end - at < 300`: the quote's place, counted from the label's.
            if 6 + js_len(&rest[..end]) < 300 {
                return rest[..end].to_owned();
            }
        }
    }

    if js_lower(description).starts_with("user ") {
        let rest = description.get(5..).unwrap_or("");

        return match rest.find(' ') {
            Some(end) => {
                let end_units = 5 + js_len(&rest[..end]);
                let cut = byte_offset_of_units(description, end_units.min(300));

                description.get(5..cut).unwrap_or("").to_owned()
            }
            None => String::new(),
        };
    }

    String::new()
}

/// `PaloAltoLogParser.read`.
pub fn read(line: &SecurityLogLine) -> Option<(PaloAltoRecord, PaloAltoReason)> {
    let record = read_palo_alto_record(&line.body)?;
    let subtype = record.lower("subtype");
    let action = record.lower("action");
    let lower_line = js_lower(&line.body);
    let written = |marker: &str| lower_line.contains(marker);
    let is_blocked = is_block_action(&action) && written(&format!(",{action},"));

    let reason = match record.log_type {
        "THREAT" => {
            let is_threat = PALO_ALTO_THREAT_SUBTYPES.contains(&subtype.as_str())
                && written(&format!(",threat,{subtype},"));
            // A WildFire verdict is a threat unless WildFire called the file benign.
            let is_wildfire_threat = subtype == "wildfire"
                && written(",threat,wildfire,")
                && !BENIGN_VERDICTS.contains(&record.lower("category").as_str());

            if is_threat || is_wildfire_threat {
                Some(PaloAltoReason::Threat)
            } else {
                is_blocked.then_some(PaloAltoReason::Blocked)
            }
        }
        "TRAFFIC" => (((subtype == "deny" || subtype == "drop")
            && written(&format!(",traffic,{subtype},")))
            || is_blocked)
            .then_some(PaloAltoReason::Blocked),
        "GLOBALPROTECT" => (record
            .lower("eventid")
            .ends_with(GLOBALPROTECT_SIGN_IN_SUFFIX)
            && written(&format!("{GLOBALPROTECT_SIGN_IN_SUFFIX},")))
        .then_some(PaloAltoReason::SignIn),
        "SYSTEM" => {
            let said = format!("{} {}", record.lower("eventid"), record.lower("opaque"));

            SYSTEM_SIGN_IN_WORDS
                .iter()
                .any(|word| said.contains(word) && written(word))
                .then_some(PaloAltoReason::AdminSignIn)
        }
        "CONFIG" => {
            let result = record.lower("result");

            (CONFIG_RESULTS.contains(&result.as_str()) && written(&format!(",{result},")))
                .then_some(PaloAltoReason::ConfigChange)
        }
        _ => None,
    }?;

    Some((record, reason))
}

/// `PaloAltoLogParser.parse`.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    match read(line) {
        Some((record, reason)) => vec![to_event(line, &record, reason)],
        None => Vec::new(),
    }
}

struct PaloAltoEventContext<'a> {
    line: &'a SecurityLogLine,
    record: &'a PaloAltoRecord,
    source_ip: String,
    destination_ip: String,
    destination_port: i32,
    place: String,
    device: String,
    from_source: String,
    to_place: String,
    attributes: Map<String, Value>,
}

impl<'a> PaloAltoEventContext<'a> {
    fn new(line: &'a SecurityLogLine, record: &'a PaloAltoRecord) -> Self {
        let source_ip = read_remote_ip_address(record.field("src"));
        let destination_ip = read_ip_address(record.field("dst"));
        let destination_port = read_port(record.field("dport"));
        let place = if destination_ip.is_empty() {
            String::new()
        } else if destination_port != 0 {
            format!("{destination_ip}:{destination_port}")
        } else {
            destination_ip.clone()
        };
        let device = record.field("serial").to_owned();
        let mut attributes = Map::new();
        for (name, value) in &record.fields {
            attributes.insert(format!("panos.{name}"), Value::String(value.clone()));
        }
        let from_source = prefixed(" from ", &source_ip);
        let to_place = prefixed(" to ", &place);
        Self {
            line,
            record,
            source_ip,
            destination_ip,
            destination_port,
            place,
            device,
            from_source,
            to_place,
            attributes,
        }
    }

    fn field(&self, name: &str) -> String {
        self.record.field(name).to_owned()
    }

    fn new_input(&self, class_uid: i32, severity: OcsfSeverity) -> LogSecurityEventInput<'a> {
        let mut input =
            LogSecurityEventInput::new(self.line, SecurityLogFormat::PaloAlto, class_uid, severity);
        input.vendor_name = PALO_ALTO_VENDOR_NAME.to_owned();
        input.product_name = PALO_ALTO_PRODUCT_NAME.to_owned();
        input.attributes = self.attributes.clone();

        if !self.device.is_empty() && !self.field("seqno").is_empty() {
            input.event_uid = format!(
                "panos:{}:{}:{}",
                self.device,
                self.record.log_type,
                self.field("seqno")
            );
        }

        input
    }
}

fn palo_alto_threat_input<'a>(ctx: &PaloAltoEventContext<'a>) -> LogSecurityEventInput<'a> {
    let (threat_name, threat_id) = read_pan_os_threat(&ctx.field("threatid"));
    let severity = pan_severity(&ctx.record.lower("severity")).unwrap_or(OcsfSeverity::Medium);
    let name = if threat_name.is_empty() {
        let subtype = ctx.field("subtype");
        format!(
            "{} detected",
            if subtype.is_empty() {
                "Threat"
            } else {
                subtype.as_str()
            }
        )
    } else {
        threat_name
    };
    let action = ctx.field("action");
    let mut input = ctx.new_input(DETECTION_FINDING, severity);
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
        "{name}{}{}{}",
        ctx.from_source,
        ctx.to_place,
        if action.is_empty() {
            String::new()
        } else {
            format!(" ({})", js_lower(&action))
        }
    );
    input.rule_name = name;
    input.rule_id = threat_id;
    input.principal_user = ctx.field("srcuser");
    input.principal_ip = ctx.source_ip.clone();
    input.target_user = ctx.field("dstuser");
    input.target_ip = ctx.destination_ip.clone();
    input.target_port = ctx.destination_port;
    input.target_resource = ctx.field("misc");
    input
}

fn palo_alto_blocked_input<'a>(ctx: &PaloAltoEventContext<'a>) -> LogSecurityEventInput<'a> {
    let is_url = ctx.record.log_type == "THREAT" && ctx.record.lower("subtype") == "url";
    let is_file_or_data = ctx.record.log_type == "THREAT" && !is_url;
    let app = ctx.field("app");
    let rule = ctx.field("rule");

    if is_file_or_data {
        let (threat_name, threat_id) = read_pan_os_threat(&ctx.field("threatid"));
        let mut input = ctx.new_input(
            DETECTION_FINDING,
            pan_severity(&ctx.record.lower("severity")).unwrap_or(OcsfSeverity::Low),
        );
        input.activity_name = "Create".to_owned();
        input.status_name = "Blocked".to_owned();
        input.message = format!(
            "{} blocked{}{}{}",
            if threat_name.is_empty() {
                "A file"
            } else {
                threat_name.as_str()
            },
            ctx.from_source,
            ctx.to_place,
            prefixed(": ", &ctx.field("misc"))
        );
        input.rule_name = threat_name;
        input.rule_id = threat_id;
        input.principal_user = ctx.field("srcuser");
        input.principal_ip = ctx.source_ip.clone();
        input.target_ip = ctx.destination_ip.clone();
        input.target_port = ctx.destination_port;
        input.target_resource = ctx.field("misc");
        return input;
    }

    let mut input = ctx.new_input(
        if is_url {
            HTTP_ACTIVITY
        } else {
            NETWORK_ACTIVITY
        },
        OcsfSeverity::Low,
    );
    input.activity_name = if is_url { "Request" } else { "Refuse" }.to_owned();
    input.status_name = "Blocked".to_owned();
    input.message = if is_url {
        let misc = ctx.field("misc");
        let to = if !misc.is_empty() {
            misc
        } else if !ctx.place.is_empty() {
            ctx.place.clone()
        } else {
            "a URL".to_owned()
        };
        format!(
            "Request to {to} blocked{}{}",
            ctx.from_source,
            if ctx.field("category").is_empty() {
                String::new()
            } else {
                format!(" ({})", ctx.field("category"))
            }
        )
    } else {
        let what = if !app.is_empty() && app != "incomplete" {
            app.as_str()
        } else {
            "Connection"
        };
        let how = [ctx.field("action"), ctx.field("subtype")]
            .into_iter()
            .find(|value| !value.is_empty())
            .unwrap_or_else(|| "deny".to_owned());
        format!(
            "{what}{}{} blocked ({}{})",
            ctx.from_source,
            ctx.to_place,
            js_lower(&how),
            prefixed(", rule ", &rule)
        )
    };
    input.principal_user = ctx.field("srcuser");
    input.principal_ip = ctx.source_ip.clone();
    input.target_user = ctx.field("dstuser");
    input.target_ip = ctx.destination_ip.clone();
    input.target_port = ctx.destination_port;
    input.target_resource = if is_url { ctx.field("misc") } else { rule };
    input
}

fn palo_alto_sign_in_input<'a>(ctx: &PaloAltoEventContext<'a>) -> LogSecurityEventInput<'a> {
    let failed = ctx.record.lower("status") == "failure";
    let user = ctx.field("srcuser");
    let ip = read_remote_ip_address(&ctx.field("public_ip"));
    let why = [ctx.field("error"), ctx.field("reason")]
        .into_iter()
        .find(|value| !value.is_empty())
        .unwrap_or_default();
    let mut input = ctx.new_input(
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
        if failed {
            "Failed GlobalProtect sign-in"
        } else {
            "GlobalProtect sign-in"
        },
        prefixed(" for ", &user),
        prefixed(" from ", &ip),
        prefixed(" to ", &ctx.field("portal")),
        if failed && !why.is_empty() {
            format!(": {}", cut_text(&why, 300))
        } else {
            String::new()
        }
    );
    input.principal_user = user;
    input.principal_ip = ip;
    input.principal_host = ctx.field("machinename");
    input.target_host = if ctx.field("portal").is_empty() {
        ctx.device.clone()
    } else {
        ctx.field("portal")
    };
    input
}

fn palo_alto_admin_sign_in_input<'a>(ctx: &PaloAltoEventContext<'a>) -> LogSecurityEventInput<'a> {
    let description = ctx.field("opaque");
    let said = format!("{} {}", ctx.record.lower("eventid"), js_lower(&description));
    let failed = SYSTEM_SIGN_IN_FAILED_WORDS
        .iter()
        .any(|word| said.contains(word));
    let user = if ctx.field("object").is_empty() {
        user_in_description(&description)
    } else {
        ctx.field("object")
    };
    let ip = address_in_description(&description);
    let mut input = ctx.new_input(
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
        "{}{}{} on the firewall{}",
        if failed {
            "Failed administrator sign-in"
        } else {
            "Administrator sign-in"
        },
        prefixed(" for ", &user),
        prefixed(" from ", &ip),
        prefixed(" ", &ctx.device)
    );
    input.principal_user = user;
    input.principal_ip = ip;
    input.target_host = ctx.device.clone();
    input
}

fn palo_alto_config_change_input<'a>(ctx: &PaloAltoEventContext<'a>) -> LogSecurityEventInput<'a> {
    let result = ctx.record.lower("result");
    let failed = result == "failed" || result == "unauthorized";
    let admin = ctx.field("admin");
    let host = read_remote_ip_address(&ctx.field("host"));
    let command = if ctx.field("cmd").is_empty() {
        "change".to_owned()
    } else {
        ctx.field("cmd")
    };
    let mut input = ctx.new_input(
        API_ACTIVITY,
        if failed {
            OcsfSeverity::Low
        } else {
            OcsfSeverity::Informational
        },
    );
    input.activity_name = cut_text(&command, 64);
    input.status_name = if failed { "Failure" } else { "Success" }.to_owned();
    input.message = format!(
        "{} ran {command}{}{}{}{}",
        if admin.is_empty() {
            "An administrator"
        } else {
            admin.as_str()
        },
        if ctx.field("path").is_empty() {
            String::new()
        } else {
            format!(" on {}", cut_text(&ctx.field("path"), 300))
        },
        prefixed(" from ", &host),
        if ctx.field("client").is_empty() {
            String::new()
        } else {
            format!(" ({})", ctx.field("client"))
        },
        if failed {
            format!(": {}", js_lower(&ctx.field("result")))
        } else {
            String::new()
        }
    );
    input.principal_user = admin;
    input.principal_ip = host;
    input.target_host = ctx.device.clone();
    input.target_resource = ctx.field("path");
    input
}

fn to_event(
    line: &SecurityLogLine,
    record: &PaloAltoRecord,
    reason: PaloAltoReason,
) -> NormalizedEvent {
    let ctx = PaloAltoEventContext::new(line, record);
    let input = match reason {
        PaloAltoReason::Threat => palo_alto_threat_input(&ctx),
        PaloAltoReason::Blocked => palo_alto_blocked_input(&ctx),
        PaloAltoReason::SignIn => palo_alto_sign_in_input(&ctx),
        PaloAltoReason::AdminSignIn => palo_alto_admin_sign_in_input(&ctx),
        PaloAltoReason::ConfigChange => palo_alto_config_change_input(&ctx),
    };

    build_log_security_event(input)
}
