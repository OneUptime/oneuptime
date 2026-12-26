//! A syslog line read: its priority, its header (RFC 5424 or RFC 3164) and the text after it
//! (`SyslogMessageParser.ts`). This is the one reader every syslog path shares: lines posted to
//! `/syslog/v1/logs`, the UDP and TCP listeners, and the line a probe forwards in `raw`, so
//! each keeps the same fields and the vendor parsers read the same text.

use crate::text::is_js_whitespace;
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The longest line a probe forwards in `raw`, in UTF-16 code units, as Node's
/// `MAX_SYSLOG_RAW_LENGTH` cut it: more than any datagram can carry.
pub const MAX_SYSLOG_RAW_LENGTH: usize = 65_536;

/// The header a line came with (`SyslogHeaderFormat`), for what treats the two apart: an
/// RFC 5424 timestamp names its time zone, an RFC 3164 one does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyslogHeaderFormat {
    /// An RFC 5424 header: a version, then a timestamp with its zone.
    Rfc5424,
    /// An RFC 3164 header: a timestamp with no zone and no year, and a host name.
    Rfc3164,
    /// A priority or nothing, and then text.
    None,
}

impl SyslogHeaderFormat {
    /// Node's name for the format (`rfc5424`, `rfc3164`, `none`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rfc5424 => "rfc5424",
            Self::Rfc3164 => "rfc3164",
            Self::None => "none",
        }
    }
}

/// Parsed representation of an RFC 5424 or RFC 3164 syslog line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedSyslogMessage {
    /// Original trimmed line.
    pub raw: String,
    /// Message text (after header / structured data / BOM stripped).
    pub message: String,
    /// Everything after an RFC 3164 header, as the device wrote it: the text after the host
    /// name, with its tag still on it (Node's `content`). A vendor's own format often starts
    /// where a tag would be (`login failure for user ...`, `Client [mac] connected ...`), so
    /// this, not `message`, is what vendor parsers read. `None` when it would be `message`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Raw PRI value (`0..=191`).
    pub priority: Option<u16>,
    /// Syslog facility (`priority / 8`).
    pub facility: Option<u16>,
    /// Syslog severity (`priority % 8`, 0 = emerg .. 7 = debug).
    pub severity: Option<u16>,
    /// RFC 5424 version (present for RFC 5424 messages).
    pub version: Option<u16>,
    /// Parsed RFC 5424 or RFC 3164 timestamp.
    pub timestamp: Option<DateTime<Utc>>,
    /// Hostname field.
    pub hostname: Option<String>,
    /// Application / tag name.
    pub app_name: Option<String>,
    /// Process ID.
    pub proc_id: Option<String>,
    /// RFC 5424 MSGID.
    pub msg_id: Option<String>,
    /// Parsed RFC 5424 structured data (`sd_id -> { param -> value }`).
    pub structured_data: HashMap<String, HashMap<String, String>>,
    /// The RFC 5424 structured data as the line wrote it, from its first `[` to the `]` that
    /// closes its last element (Node's `structuredDataRaw`). `None` without any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_data_raw: Option<String>,
}

/// Parses an RFC 5424, RFC 3164, or fallback raw syslog message that came in just now.
pub fn parse_syslog_message(raw: &str) -> Option<ParsedSyslogMessage> {
    parse_syslog_message_received_at(raw, Utc::now())
}

/// [`parse_syslog_message`], for a message that came in at `received_at`: an RFC 3164 timestamp
/// does not say its year ([`time_without_a_year`]).
pub fn parse_syslog_message_received_at(
    raw: &str,
    received_at: DateTime<Utc>,
) -> Option<ParsedSyslogMessage> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (priority, facility, severity, rest) = parse_syslog_pri(trimmed);

    if let Some(parsed) = parse_rfc5424(trimmed, rest, priority, facility, severity) {
        return Some(parsed);
    }

    if let Some(parsed) = parse_rfc3164(trimmed, rest, priority, facility, severity, received_at) {
        return Some(parsed);
    }

    Some(ParsedSyslogMessage {
        raw: trimmed.to_string(),
        message: strip_bom(rest.trim()).to_string(),
        content: None,
        priority,
        facility,
        severity,
        version: None,
        timestamp: None,
        hostname: None,
        app_name: None,
        proc_id: None,
        msg_id: None,
        structured_data: HashMap::new(),
        structured_data_raw: None,
    })
}

/// A message without the byte order mark RFC 5424 allows before it (`stripBom`): the
/// character, then the letters `BOM` that the RFC's own examples, and the devices that copied
/// them, write in its place, then the white space after it.
fn strip_bom(s: &str) -> &str {
    let without_mark = s.strip_prefix('\u{feff}').unwrap_or(s);
    without_mark
        .strip_prefix("BOM")
        .unwrap_or(without_mark)
        .trim_start_matches(is_js_whitespace)
}

/// The priority as Node's PRIORITY (`/^<(\d{1,3})>/`) reads it: one to three
/// digits and nothing else, so any value up to 999, with the facility
/// `priority / 8` and the severity `priority % 8`.
fn parse_syslog_pri(s: &str) -> (Option<u16>, Option<u16>, Option<u16>, &str) {
    let digits = s.strip_prefix('<').map_or(0, |after| {
        after.bytes().take_while(u8::is_ascii_digit).count()
    });
    let closed = s.as_bytes().get(digits + 1) == Some(&b'>');
    match s
        .get(1..=digits)
        .filter(|_| (1..=3).contains(&digits) && closed)
    {
        Some(text) => {
            let pri = text
                .bytes()
                .fold(0_u16, |pri, digit| pri * 10 + u16::from(digit - b'0'));
            (Some(pri), Some(pri / 8), Some(pri % 8), &s[digits + 2..])
        }
        None => (None, None, None, s),
    }
}

fn parse_rfc5424(
    raw: &str,
    rest: &str,
    priority: Option<u16>,
    facility: Option<u16>,
    severity: Option<u16>,
) -> Option<ParsedSyslogMessage> {
    let mut parts = Vec::with_capacity(7);
    let mut cursor = rest.trim_start();
    for _ in 0..6 {
        let ws = cursor.find(char::is_whitespace)?;
        parts.push(&cursor[..ws]);
        cursor = cursor[ws..].trim_start();
    }
    parts.push(cursor);

    let ver_str = parts[0];
    if ver_str.is_empty()
        || ver_str.len() > 3
        || ver_str.starts_with('0')
        || !ver_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let version = ver_str.parse::<u16>().ok()?;
    let ts_tok = parts[1];
    let timestamp = if ts_tok == "-" || ts_tok.eq_ignore_ascii_case("NILVALUE") {
        None
    } else {
        DateTime::parse_from_rfc3339(ts_tok)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    };
    let opt_nil = |t: &str| {
        if t.is_empty() || t == "-" {
            None
        } else {
            Some(t.to_string())
        }
    };

    let (structured_data, msg) = parse_rfc5424_sd_and_msg(parts[6]);
    // The structured data as written: what the message leaves of it, but the space between.
    let written = parts[6].trim_start();
    let structured_data_raw = written
        .starts_with('[')
        .then(|| written.get(..written.len().saturating_sub(msg.len())))
        .flatten()
        .map(str::trim_end)
        .filter(|raw| !raw.is_empty())
        .map(str::to_string);
    Some(ParsedSyslogMessage {
        raw: raw.to_string(),
        message: strip_bom(msg).to_string(),
        content: None,
        priority,
        facility,
        severity,
        version: Some(version),
        timestamp,
        hostname: opt_nil(parts[2]),
        app_name: opt_nil(parts[3]),
        proc_id: opt_nil(parts[4]),
        msg_id: opt_nil(parts[5]),
        structured_data,
        structured_data_raw,
    })
}

/// The structured data and the message after it. Well-formed elements are
/// read as Node's strict reader reads them (`\"`, `\\` and `\]` escapes,
/// unquoted values, one element after another).
/// Malformed ones are not: Node drops an element that is never closed, and
/// recovers a malformed closed one by bracket depth, keeping only its
/// `name=value` parameters and dropping it when it has none; this keeps
/// what it read of either. Node's recovery is not ported.
fn parse_rfc5424_sd_and_msg(input: &str) -> (HashMap<String, HashMap<String, String>>, &str) {
    let trimmed = input.trim_start();
    if let Some(after_dash) = trimmed.strip_prefix('-') {
        return (HashMap::new(), after_dash.trim_start());
    }
    if !trimmed.starts_with('[') {
        return (HashMap::new(), trimmed);
    }

    let mut sd_map: HashMap<String, HashMap<String, String>> = HashMap::new();
    let bytes = trimmed.as_bytes();
    // At an element's `[` each time round.
    let mut i = 0usize;

    loop {
        i += 1;
        let id_start = i;
        while i < bytes.len() && bytes[i] != b' ' && bytes[i] != b']' {
            i += 1;
        }
        let sd_id = trimmed[id_start..i].to_string();
        let mut params = HashMap::new();

        while i < bytes.len() && bytes[i] != b']' {
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] == b']' {
                break;
            }
            let key_start = i;
            while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b']' && bytes[i] != b' ' {
                i += 1;
            }
            let key = trimmed[key_start..i].to_string();
            if i < bytes.len() && bytes[i] == b'=' {
                i += 1;
                if i < bytes.len() && bytes[i] == b'"' {
                    i += 1;
                    let mut val = String::new();
                    // `i` stays on a character boundary: it moves past whole
                    // characters, or past a backslash and the ASCII it escapes.
                    while let Some(ch) = trimmed[i..].chars().next() {
                        if ch == '\\' {
                            if let Some(&escaped @ (b'"' | b'\\' | b']')) = bytes.get(i + 1) {
                                val.push(char::from(escaped));
                                i += 2;
                                continue;
                            }
                        }
                        i += ch.len_utf8();
                        if ch == '"' {
                            break;
                        }
                        val.push(ch);
                    }
                    if !key.is_empty() {
                        params.insert(key, val);
                    }
                } else {
                    let val_start = i;
                    while i < bytes.len() && bytes[i] != b' ' && bytes[i] != b']' {
                        i += 1;
                    }
                    if !key.is_empty() {
                        params.insert(key, trimmed[val_start..i].to_string());
                    }
                }
            }
        }
        if i < bytes.len() && bytes[i] == b']' {
            i += 1;
        }
        if !sd_id.is_empty() {
            sd_map.insert(sd_id, params);
        }
        let next_non_ws = trimmed[i..].trim_start();
        if !next_non_ws.starts_with('[') {
            return (sd_map, next_non_ws);
        }
        i = trimmed.len() - next_non_ws.len();
    }
}

/// The time a device wrote as a month, a day and a time of day, read as UTC: it says neither its
/// year nor its zone. The year is the one that puts the time nearest to `received_at`, so that a
/// message written just before the new year is not a year ahead when it comes in just after. `None`
/// for a day that neither the year of `received_at` nor the one before or after it has.
pub fn time_without_a_year(
    month: u32,
    day: u32,
    time: NaiveTime,
    received_at: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let year = received_at.year();
    (year - 1..=year + 1)
        .filter_map(|year| NaiveDate::from_ymd_opt(year, month, day))
        .map(|date| date.and_time(time).and_utc())
        .min_by_key(|at| (*at - received_at).abs())
}

fn parse_rfc3164(
    raw: &str,
    rest: &str,
    priority: Option<u16>,
    facility: Option<u16>,
    severity: Option<u16>,
    received_at: DateTime<Utc>,
) -> Option<ParsedSyslogMessage> {
    let trimmed = rest.trim_start();
    // Expect "Mon DD HH:MM:SS ..." (min 15 chars)
    if trimmed.len() < 16 {
        return None;
    }
    // `get`: a line may start with any letters, and its fourth byte be inside one.
    let month = match trimmed.get(..3)? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let after_mon = trimmed[3..].trim_start();
    let day_end = after_mon.find(char::is_whitespace)?;
    let day = after_mon[..day_end].parse::<u32>().ok()?;
    let after_day = after_mon[day_end..].trim_start();
    let time_end = after_day.find(char::is_whitespace)?;
    let time_tok = &after_day[..time_end];
    if time_tok.len() != 8 || time_tok.as_bytes()[2] != b':' || time_tok.as_bytes()[5] != b':' {
        return None;
    }
    let timestamp = NaiveTime::parse_from_str(time_tok, "%H:%M:%S")
        .ok()
        .and_then(|time| time_without_a_year(month, day, time, received_at));

    let after_time = after_day[time_end..].trim_start();
    let (host_or_tag, remainder) = match after_time.find(char::is_whitespace) {
        Some(idx) => (&after_time[..idx], after_time[idx..].trim_start()),
        None => (after_time, ""),
    };

    if host_or_tag.starts_with("CEF:") {
        return Some(ParsedSyslogMessage {
            raw: raw.to_string(),
            message: after_time.to_string(),
            content: None,
            priority,
            facility,
            severity,
            version: None,
            timestamp,
            hostname: None,
            app_name: None,
            proc_id: None,
            msg_id: None,
            structured_data: HashMap::new(),
            structured_data_raw: None,
        });
    }

    if let Some(tag_no_colon) = host_or_tag.strip_suffix(':') {
        let (app_name, proc_id) = split_syslog_tag(tag_no_colon);
        let message = strip_bom(remainder);
        return Some(ParsedSyslogMessage {
            raw: raw.to_string(),
            message: message.to_string(),
            // No host name: the tag stands in its place, and the content starts at the tag.
            content: content_unless_message(after_time.trim(), message),
            priority,
            facility,
            severity,
            version: None,
            timestamp,
            hostname: None,
            app_name: Some(app_name),
            proc_id,
            msg_id: None,
            structured_data: HashMap::new(),
            structured_data_raw: None,
        });
    }

    let hostname = Some(host_or_tag.to_string());
    if remainder.starts_with("CEF:") {
        return Some(ParsedSyslogMessage {
            raw: raw.to_string(),
            message: remainder.to_string(),
            content: None,
            priority,
            facility,
            severity,
            version: None,
            timestamp,
            hostname,
            app_name: None,
            proc_id: None,
            msg_id: None,
            structured_data: HashMap::new(),
            structured_data_raw: None,
        });
    }

    let (app_name, proc_id, msg) =
        if let Some((first, after_first)) = remainder.split_once(char::is_whitespace) {
            if let Some(tag_no_colon) = first.strip_suffix(':') {
                let (app, pid) = split_syslog_tag(tag_no_colon);
                (Some(app), pid, after_first.trim_start())
            } else if !first.contains('=') {
                if let Some(colon_idx) = first.find(':') {
                    let (app, pid) = split_syslog_tag(&first[..colon_idx]);
                    let after_colon = &remainder[colon_idx + 1..];
                    (Some(app), pid, after_colon.trim_start())
                } else {
                    let (app, pid) = split_syslog_tag(first);
                    (Some(app), pid, after_first.trim_start())
                }
            } else {
                (None, None, remainder)
            }
        } else if let Some(tag_no_colon) = remainder.strip_suffix(':') {
            let (app, pid) = split_syslog_tag(tag_no_colon);
            (Some(app), pid, "")
        } else {
            (None, None, remainder)
        };

    let message = strip_bom(msg);
    Some(ParsedSyslogMessage {
        raw: raw.to_string(),
        message: message.to_string(),
        // The text after the host name, its tag still on it.
        content: content_unless_message(remainder.trim(), message),
        priority,
        facility,
        severity,
        version: None,
        timestamp,
        hostname,
        app_name,
        proc_id,
        msg_id: None,
        structured_data: HashMap::new(),
        structured_data_raw: None,
    })
}

/// Node's `content`, kept only where it is not the message itself.
fn content_unless_message(content: &str, message: &str) -> Option<String> {
    (content != message).then(|| content.to_string())
}

fn split_syslog_tag(tag: &str) -> (String, Option<String>) {
    if let Some(open) = tag.find('[') {
        if let Some(close) = tag[open + 1..].find(']') {
            let app = tag[..open].trim().to_string();
            let pid = tag[open + 1..open + 1 + close].trim();
            return (
                app,
                if pid.is_empty() {
                    None
                } else {
                    Some(pid.to_string())
                },
            );
        }
    }
    (tag.trim().to_string(), None)
}

impl ParsedSyslogMessage {
    /// The header the line came with (`getSyslogHeaderFormat`): RFC 5424 when it has a version,
    /// RFC 3164 when it has a timestamp or a host name, else none.
    pub fn header_format(&self) -> SyslogHeaderFormat {
        if self.version.is_some() {
            SyslogHeaderFormat::Rfc5424
        } else if self.timestamp.is_some() || self.hostname.is_some() {
            SyslogHeaderFormat::Rfc3164
        } else {
            SyslogHeaderFormat::None
        }
    }

    /// Whether the line had a priority at all. A line without one says nothing of its facility
    /// or severity: a relay assumes them (user, notice), and its vendor's format may state the
    /// severity.
    pub fn has_priority(&self) -> bool {
        self.priority.is_some() && self.facility.is_some() && self.severity.is_some()
    }
}

/// The attribute a structured-data parameter is kept as (`syslogStructuredDataAttributeKey`):
/// `syslog.structured.<SD-ID>.<name>`, with each character of either but letters, digits,
/// `_`, `.` and `-` made `_` (one for each UTF-16 unit, as JavaScript's replace counts them).
pub fn syslog_structured_data_attribute_key(sd_id: &str, name: &str) -> String {
    let safe = |text: &str| {
        text.chars()
            .flat_map(|c| {
                let kept = c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
                let times = if kept { 1 } else { c.len_utf16() };
                std::iter::repeat_n(if kept { c } else { '_' }, times)
            })
            .collect::<String>()
    };
    format!("syslog.structured.{}.{}", safe(sd_id), safe(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> ParsedSyslogMessage {
        parse_syslog_message(line).unwrap_or_else(|| ParsedSyslogMessage {
            raw: String::new(),
            message: String::new(),
            content: None,
            priority: None,
            facility: None,
            severity: None,
            version: None,
            timestamp: None,
            hostname: None,
            app_name: None,
            proc_id: None,
            msg_id: None,
            structured_data: HashMap::new(),
            structured_data_raw: None,
        })
    }

    #[test]
    fn each_line_has_the_header_node_said_it_had() {
        for (line, format) in [
            (
                r#"<165>1 2026-10-13T10:11:09.003Z core-sw1 evntslog 4711 ID47 [meta sequenceId="9"] An application event"#,
                SyslogHeaderFormat::Rfc5424,
            ),
            // A version with every other field nil is RFC 5424 still.
            ("<13>1 - - - - - - link up", SyslogHeaderFormat::Rfc5424),
            (
                "<14>Jan  7 20:22:55 10.1.1.5 00076 ports: port 3 is now on-line",
                SyslogHeaderFormat::Rfc3164,
            ),
            // A tag where the host name would be: a timestamp, so RFC 3164.
            (
                "<14>May 29 12:17:20 SNTP[7]: sync ok",
                SyslogHeaderFormat::Rfc3164,
            ),
            ("interface,info ether1 link down", SyslogHeaderFormat::None),
            ("<13>something no parser knows", SyslogHeaderFormat::None),
        ] {
            assert_eq!(read(line).header_format(), format, "{line}");
        }
        assert_eq!(SyslogHeaderFormat::Rfc5424.as_str(), "rfc5424");
        assert_eq!(SyslogHeaderFormat::Rfc3164.as_str(), "rfc3164");
        assert_eq!(SyslogHeaderFormat::None.as_str(), "none");
    }

    #[test]
    fn a_time_without_a_year_is_in_the_year_that_puts_it_nearest_to_when_it_came_in() {
        let read = |written: &str, received_at: &str| {
            let line = format!("<14>{written} fw-1 app: text");
            let received_at = received_at.parse().unwrap_or_default();
            let read = parse_syslog_message_received_at(&line, received_at)?;
            Some(read.timestamp?.format("%Y %b %e %H:%M:%S").to_string())
        };
        for (written, received_at, year) in [
            // Written before midnight and in after it, a moment later or in the morning.
            ("Dec 31 23:59:58", "2026-12-31T23:59:59Z", 2026),
            ("Dec 31 23:59:58", "2027-01-01T00:00:03Z", 2026),
            ("Dec 31 23:59:58", "2027-01-01T09:30:00Z", 2026),
            // A clock that is a little ahead, before midnight and after it.
            ("Jan  1 00:01:00", "2026-12-31T23:59:30Z", 2027),
            ("Jan  1 00:01:00", "2027-01-01T00:01:02Z", 2027),
            // Local times east of UTC in the last hours of a year, and west of it in the first.
            ("Jan  1 08:15:00", "2026-12-31T23:15:02Z", 2027),
            ("Dec 31 16:00:05", "2027-01-01T00:00:06Z", 2026),
            // The day that only a leap year has.
            ("Feb 29 23:59:59", "2028-02-29T23:59:59Z", 2028),
            ("Feb 29 23:59:59", "2028-03-01T00:00:01Z", 2028),
            ("Feb 29 12:00:00", "2029-01-01T00:01:00Z", 2028),
            // Any other day.
            ("Feb  5 17:32:18", "2026-06-15T12:00:00Z", 2026),
        ] {
            let expected = format!("{year} {written}");
            assert_eq!(read(written, received_at), Some(expected), "{received_at}");
        }
        // No year around this one has the day, or no year at all.
        assert_eq!(read("Feb 29 12:00:00", "2026-06-15T12:00:00Z"), None);
        assert_eq!(read("Feb 30 12:00:00", "2028-03-01T12:00:00Z"), None);
    }

    #[test]
    fn a_line_has_a_priority_only_when_it_starts_with_one() {
        assert!(read("<0>Oct 13 10:11:09 core-sw1 kernel: panic").has_priority());
        assert!(read("<190>%LINK-3-UPDOWN: Interface Gi0/1, changed state to down").has_priority());
        // Node's PRIORITY reads any three digits, past the 191 a facility allows.
        assert!(read("<999>text").has_priority());
        for line in [
            "system,error,critical login failure for user guest from 192.168.88.17 via ssh",
            "<>text",
            "<1000>text",
            "<abc>text",
            "GET / HTTP/1.1",
        ] {
            assert!(!read(line).has_priority(), "{line}");
        }
    }

    #[test]
    fn a_structured_data_parameter_is_kept_under_a_key_a_search_can_name() {
        assert_eq!(
            syslog_structured_data_attribute_key("exampleSDID@32473", "iut"),
            "syslog.structured.exampleSDID_32473.iut"
        );
        assert_eq!(
            syslog_structured_data_attribute_key("meta", "sequenceId"),
            "syslog.structured.meta.sequenceId"
        );
        // One `_` for each UTF-16 unit, as JavaScript's replace counts them.
        assert_eq!(
            syslog_structured_data_attribute_key("a b", "😀"),
            "syslog.structured.a_b.__"
        );
    }
}
