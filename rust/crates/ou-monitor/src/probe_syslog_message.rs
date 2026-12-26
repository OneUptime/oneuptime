//! What a syslog message a probe forwards says, before anyone asks whose it is
//! (`ProbeSyslogIngestService.deserializeSyslogMessage`, `readMessage` and `resolveLogTime`):
//!
//! 1. The message is rebuilt from the JSON the probe posted; what is no message is skipped.
//! 2. The line the probe heard (`raw`) is read again with the reader every syslog path shares
//!    ([`parse_syslog_message`]), so a forwarded line keeps the fields a posted one keeps: its
//!    RFC 5424 structured data, its process and message ids, the text after its header as the
//!    vendor parsers read it, and whether it had a priority at all. A probe older than `raw`
//!    sends what it read itself, and that is used as it is.
//! 3. The time its log is stored under: the time the probe heard it, unless the line was held
//!    back by a sender that names its time zone.

use crate::criteria::date_at;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_network_events::syslog::message::{
    parse_syslog_message, ParsedSyslogMessage, SyslogHeaderFormat, MAX_SYSLOG_RAW_LENGTH,
};
use ou_network_events::syslog::vendor::SyslogParseInput;
use ou_network_events::text::{js_prefix, js_trim};
use serde_json::Value;
use std::collections::HashMap;

/// The facility a relay assumes for a line that gives none: user (`DEFAULT_SYSLOG_FACILITY`).
pub const DEFAULT_SYSLOG_FACILITY: u16 = 1;
/// The severity a relay assumes for a line that gives none: notice (`DEFAULT_SYSLOG_SEVERITY`).
pub const DEFAULT_SYSLOG_SEVERITY: u16 = 5;

/// How far a device's clock may be from the server's before its timestamp is not believed
/// (`MAX_DEVICE_CLOCK_SKEW_IN_MS`). An RFC 3164 timestamp names no time zone and no year, so a
/// device set to local time, or with a clock nobody set, writes a time hours or years off, and
/// a log stored under it is outside every "last five minutes" a monitor or a person looks at.
pub const MAX_DEVICE_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;

/// How old a timestamp that does name its time zone (RFC 5424) may be
/// (`MAX_BUFFERED_MESSAGE_AGE_IN_MS`). A sender that buffers while its link is down sends true,
/// old times, and they are kept; a clock that reads 1970 is not that.
pub const MAX_BUFFERED_MESSAGE_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// A message as a probe posts it (`SyslogMessage`). The facility and severity are what the
/// probe read from the line's priority, as the numbers it sent.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeSyslogMessage {
    /// The address the line came from, trimmed.
    pub source_ip_address: String,
    /// The facility the probe read.
    pub facility: f64,
    /// The severity the probe read.
    pub severity: f64,
    /// The probe's reading of the line's time: the time it received it, when it read none.
    pub timestamp: DateTime<Utc>,
    /// The host name the probe read, when not blank.
    pub hostname: Option<String>,
    /// The program the probe read, when not blank.
    pub app_name: Option<String>,
    /// The text the probe read after the header (an empty one is still a message).
    pub message: String,
    /// When the probe received the line: the time it was posted, when the probe says none.
    pub received_at: DateTime<Utc>,
    /// The line as the device sent it, cut to [`MAX_SYSLOG_RAW_LENGTH`]; `None` from a probe
    /// older than `raw`, and for a blank one.
    pub raw: Option<String>,
}

impl ProbeSyslogMessage {
    /// The message a probe posted (`deserializeSyslogMessage`), or `None` for what is not one:
    /// not an object, no address, no text, or a facility or severity that is no number. A time
    /// that is missing or unreadable falls back: the timestamp to the receive time, the receive
    /// time to `now`.
    pub fn from_json(value: &Value, now: DateTime<Utc>) -> Option<Self> {
        let object = value.as_object()?;
        let source_ip_address = object
            .get("sourceIpAddress")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|address| !address.is_empty())?
            .to_string();
        let message = object.get("message").and_then(Value::as_str)?.to_string();
        let facility = js_number(object.get("facility"))?;
        let severity = js_number(object.get("severity"))?;
        let received_at = date_at(object.get("receivedAt")).unwrap_or(now);
        let trimmed_text = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .map(js_trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let raw = object
            .get("raw")
            .and_then(Value::as_str)
            .filter(|raw| !js_trim(raw).is_empty())
            .map(|raw| js_prefix(raw, MAX_SYSLOG_RAW_LENGTH).to_string());
        Some(Self {
            source_ip_address,
            facility,
            severity,
            timestamp: date_at(object.get("timestamp")).unwrap_or(received_at),
            hostname: trimmed_text("hostname"),
            app_name: trimmed_text("appName"),
            message,
            received_at,
            raw,
        })
    }
}

/// A field as JavaScript's `Number(value)` reads it, for what Node took as a number: a number,
/// a numeric text (a blank one is 0) or a boolean. `None` for a field that is missing, `null`,
/// or no number.
fn js_number(value: Option<&Value>) -> Option<f64> {
    let number = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => js_text_number(js_trim(text))?,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Null | Value::Array(_) | Value::Object(_) => return None,
    };
    (!number.is_nan()).then_some(number)
}

/// A trimmed text as a JavaScript number: decimal, `Infinity`, or `0x`, `0o` and `0b` integers.
fn js_text_number(text: &str) -> Option<f64> {
    if text.is_empty() {
        return Some(0.0);
    }
    let unsigned = text.trim_start_matches(['+', '-']);
    if unsigned.len() + 1 < text.len() {
        return None;
    }
    if unsigned == "Infinity" {
        return Some(if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = text.strip_prefix(prefix) {
            // Integers only, and never signed.
            return u64::from_str_radix(digits, radix)
                .ok()
                .map(|integer| integer as f64);
        }
    }
    // Rust also reads `inf` and `NaN`, which JavaScript does not.
    if unsigned
        .chars()
        .any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E')
    {
        return None;
    }
    text.parse::<f64>().ok()
}

/// A facility or severity as a code: the number, when it is a whole one a code can be.
pub fn syslog_code(value: f64) -> Option<u16> {
    (value.fract() == 0.0 && (0.0..=f64::from(u16::MAX)).contains(&value)).then_some(value as u16)
}

/// A facility or severity as the row builder takes it: the code, when a byte holds it, else
/// one past every code (255), which names nothing and is stored as no log severity.
pub fn syslog_code_byte(value: f64) -> u8 {
    syslog_code(value)
        .and_then(|code| u8::try_from(code).ok())
        .unwrap_or(u8::MAX)
}

/// A facility or severity as JavaScript writes the number: a whole one with no fraction.
pub fn syslog_code_text(value: f64) -> String {
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        // `-0` is `0` to JavaScript.
        return format!("{}", value as i64);
    }
    value.to_string()
}

/// A message as it is read (`ReadProbeSyslogMessage`): the header's fields, and the text after
/// them.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadProbeSyslogMessage {
    /// The address the line came from.
    pub source_ip_address: String,
    /// The facility the line's priority gives, else the one a relay assumes.
    pub facility: f64,
    /// The severity the line's priority gives, else the one a relay assumes.
    pub severity: f64,
    /// `false` when the line had no priority: its facility and severity are assumed.
    pub has_priority: bool,
    /// The probe's reading of the line's time: an RFC 3164 timestamp has no zone, and the
    /// probe sits where the device does.
    pub timestamp: DateTime<Utc>,
    /// When the probe received the line.
    pub received_at: DateTime<Utc>,
    /// The header the line came with; `None` from a probe older than `raw`.
    pub header_format: Option<SyslogHeaderFormat>,
    /// The header's host name.
    pub hostname: Option<String>,
    /// The program that wrote the line.
    pub app_name: Option<String>,
    /// Its process id.
    pub proc_id: Option<String>,
    /// Its RFC 5424 message id.
    pub msg_id: Option<String>,
    /// The RFC 5424 structured data as the line wrote it.
    pub structured_data_raw: Option<String>,
    /// The RFC 5424 structured data, element by element.
    pub structured_data: HashMap<String, HashMap<String, String>>,
    /// The log body.
    pub message: String,
    /// Everything after the header, when that is more than the body: what vendor parsers read.
    pub content: Option<String>,
}

impl ReadProbeSyslogMessage {
    /// A message's header and text (`readMessage`). The line the probe heard is read with the
    /// reader the HTTP syslog path uses; without one, what the probe read is used, with the
    /// tag it split off put back in front of the text for the vendors whose format starts at
    /// it. The time is the probe's reading either way.
    pub fn of(message: &ProbeSyslogMessage) -> Self {
        match message.raw.as_deref().and_then(parse_syslog_message) {
            Some(parsed) => Self::from_line(message, parsed),
            None => Self::from_probe_fields(message),
        }
    }

    fn from_line(message: &ProbeSyslogMessage, parsed: ParsedSyslogMessage) -> Self {
        let has_priority = parsed.has_priority();
        let header_format = parsed.header_format();
        let code = |read: Option<u16>, assumed: u16| {
            f64::from(read.filter(|_| has_priority).unwrap_or(assumed))
        };
        Self {
            source_ip_address: message.source_ip_address.clone(),
            facility: code(parsed.facility, DEFAULT_SYSLOG_FACILITY),
            severity: code(parsed.severity, DEFAULT_SYSLOG_SEVERITY),
            has_priority,
            timestamp: message.timestamp,
            received_at: message.received_at,
            header_format: Some(header_format),
            hostname: parsed.hostname,
            app_name: parsed.app_name,
            proc_id: parsed.proc_id,
            msg_id: parsed.msg_id,
            structured_data_raw: parsed.structured_data_raw,
            structured_data: parsed.structured_data,
            message: parsed.message,
            content: parsed.content,
        }
    }

    fn from_probe_fields(message: &ProbeSyslogMessage) -> Self {
        Self {
            source_ip_address: message.source_ip_address.clone(),
            facility: message.facility,
            severity: message.severity,
            has_priority: true,
            timestamp: message.timestamp,
            received_at: message.received_at,
            header_format: None,
            hostname: message.hostname.clone(),
            app_name: message.app_name.clone(),
            proc_id: None,
            msg_id: None,
            structured_data_raw: None,
            structured_data: HashMap::new(),
            message: message.message.clone(),
            content: message
                .app_name
                .as_deref()
                .map(|app_name| format!("{app_name}: {}", message.message)),
        }
    }

    /// What the vendor parsers read of the message.
    pub fn parse_input(&self) -> SyslogParseInput<'_> {
        SyslogParseInput {
            message: &self.message,
            content: self.content.as_deref(),
            hostname: self.hostname.as_deref(),
            app_name: self.app_name.as_deref(),
        }
    }

    /// The severity the log is stored with: a line without a priority says nothing of its
    /// severity itself, but its vendor's format may (RouterOS's topics, a CEF severity).
    pub fn effective_severity(&self, stated_by_format: Option<u8>) -> f64 {
        match stated_by_format.filter(|severity| *severity <= 7) {
            Some(stated) if !self.has_priority => f64::from(stated),
            _ => self.severity,
        }
    }
}

/// The time a log is stored under (`ResolvedLogTime`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedLogTime {
    /// The time the log is stored under.
    pub time: DateTime<Utc>,
    /// The device's own time, when the log is not stored under it.
    pub device_time: Option<DateTime<Utc>>,
}

impl ResolvedLogTime {
    /// The attribute that keeps the device's own time beside a log that is not stored under it.
    pub fn device_time_attribute(&self) -> Option<(String, String)> {
        let written = self.device_time?;
        let written = written.to_rfc3339_opts(SecondsFormat::Millis, true);
        Some(("syslog.deviceTime".to_string(), written))
    }
}

/// The time a log is stored under (`resolveLogTime`).
///
/// A message that arrives as it is written, the device's time and the probe's within five
/// minutes of each other, is stored at the time the probe received it. The probe's clock is
/// one clock for every device it hears, it has milliseconds where most devices' timestamps
/// have whole seconds, and it runs in the order things arrived: a link that goes down and comes
/// back within a second is stored in that order, and a device whose clock is four minutes
/// behind does not file its events where a monitor's last five minutes are about to move on
/// from.
///
/// A message older than that was held back before it was sent, by a sender that buffered while
/// its link was down. Its own time is the only record of when it happened, and is believed when
/// it names its zone (RFC 5424) and is no older than a buffer can be.
///
/// Anything else is a clock that cannot be believed: hours off with no zone (a device in another
/// time zone), in the future, or older than a week. The log is stored at the time it was
/// received, and the device's time is kept beside it.
///
/// The time it was received is the probe's, unless the probe's own clock disagrees with the
/// server's: then it is the server's (`now`).
pub fn resolve_log_time(
    timestamp: DateTime<Utc>,
    received_at: DateTime<Utc>,
    header_format: Option<SyslogHeaderFormat>,
    now: DateTime<Utc>,
) -> ResolvedLogTime {
    // In milliseconds, as JavaScript's dates count.
    let skew = MAX_DEVICE_CLOCK_SKEW_MS;
    let received = if (received_at.timestamp_millis() - now.timestamp_millis()).abs() <= skew {
        received_at
    } else {
        now
    };
    let stored_at_receipt = ResolvedLogTime {
        time: received,
        device_time: None,
    };
    // The probe had no time to read: the timestamp is the time it received the line.
    if timestamp.timestamp_millis() == received_at.timestamp_millis() {
        return stored_at_receipt;
    }
    let behind = received.timestamp_millis() - timestamp.timestamp_millis();
    if behind.abs() <= skew {
        return stored_at_receipt;
    }
    if header_format == Some(SyslogHeaderFormat::Rfc5424)
        && behind > 0
        && behind <= MAX_BUFFERED_MESSAGE_AGE_MS
    {
        return ResolvedLogTime {
            time: timestamp,
            device_time: None,
        };
    }
    ResolvedLogTime {
        time: received,
        device_time: Some(timestamp),
    }
}

/// The time a log is stored under when a relay or a server posts the message itself
/// (`/syslog/v1/logs`), and it arrives at `received_at`.
///
/// A time that names its zone (RFC 5424) is when it happened, however long the message was held
/// back. One that names no zone is read as UTC, and is believed when it is within five minutes of
/// `received_at`. It is hours off for a device that is set to its local time, and a log stored
/// under it is in no monitor's last minutes and in nobody's last hour: that log is stored at the
/// time the message arrived, and the device's time is kept beside it.
pub fn resolve_posted_log_time(
    message: &ParsedSyslogMessage,
    received_at: DateTime<Utc>,
) -> ResolvedLogTime {
    let Some(written) = message.timestamp else {
        return ResolvedLogTime {
            time: received_at,
            device_time: None,
        };
    };
    let names_its_zone = message.header_format() == SyslogHeaderFormat::Rfc5424;
    let apart = written.timestamp_millis() - received_at.timestamp_millis();
    if names_its_zone || apart.abs() <= MAX_DEVICE_CLOCK_SKEW_MS {
        return ResolvedLogTime {
            time: written,
            device_time: None,
        };
    }
    ResolvedLogTime {
        time: received_at,
        device_time: Some(written),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration as ChronoDuration, TimeZone};
    use serde_json::json;

    const HOUR: i64 = 60 * 60 * 1000;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, 13, 10, 11, 12)
            .single()
            .unwrap_or_default()
    }

    fn at(offset_ms: i64) -> DateTime<Utc> {
        now() + ChronoDuration::milliseconds(offset_ms)
    }

    fn received() -> DateTime<Utc> {
        at(-2000)
    }

    fn device_time() -> DateTime<Utc> {
        at(-3000)
    }

    fn message(raw: Option<&str>) -> ProbeSyslogMessage {
        ProbeSyslogMessage {
            source_ip_address: "10.0.0.2".to_string(),
            facility: 23.0,
            severity: 3.0,
            timestamp: device_time(),
            hostname: None,
            app_name: None,
            message: "as the probe read it".to_string(),
            received_at: received(),
            raw: raw.map(str::to_string),
        }
    }

    #[test]
    fn the_message_a_probe_posted_is_rebuilt() {
        let message = ProbeSyslogMessage::from_json(
            &json!({
                "sourceIpAddress": " 10.0.0.2 ",
                "facility": 23,
                "severity": "3",
                "timestamp": device_time().to_rfc3339(),
                "hostname": " core-sw1 ",
                "appName": "45",
                "message": "text",
                "receivedAt": received().to_rfc3339(),
                "raw": "<187>text",
            }),
            now(),
        );
        assert_eq!(
            message,
            Some(ProbeSyslogMessage {
                source_ip_address: "10.0.0.2".to_string(),
                facility: 23.0,
                severity: 3.0,
                timestamp: device_time(),
                hostname: Some("core-sw1".to_string()),
                app_name: Some("45".to_string()),
                message: "text".to_string(),
                received_at: received(),
                raw: Some("<187>text".to_string()),
            })
        );
    }

    #[test]
    fn a_missing_or_unreadable_time_falls_back() {
        let message = ProbeSyslogMessage::from_json(
            &json!({
                "sourceIpAddress": "10.0.0.2",
                "facility": 1,
                "severity": 5,
                "message": "text",
                "timestamp": "not a date",
            }),
            now(),
        );
        // The receive time to now, and the timestamp to the receive time.
        assert_eq!(message.as_ref().map(|m| m.received_at), Some(now()));
        assert_eq!(message.as_ref().map(|m| m.timestamp), Some(now()));
    }

    #[test]
    fn a_blank_host_tag_or_line_is_absent_and_an_empty_text_is_still_a_message(
    ) -> Result<(), &'static str> {
        let message = ProbeSyslogMessage::from_json(
            &json!({
                "sourceIpAddress": "10.0.0.2",
                "facility": 1,
                "severity": 5,
                "message": "",
                "hostname": "  ",
                "appName": 12,
                "raw": "   ",
            }),
            now(),
        );
        let message = message.ok_or("an empty text is a message")?;
        assert_eq!(message.hostname, None);
        assert_eq!(message.app_name, None);
        assert_eq!(message.raw, None);
        assert_eq!(message.message, "");
        Ok(())
    }

    #[test]
    fn a_line_no_datagram_could_carry_is_cut() {
        let message = ProbeSyslogMessage::from_json(
            &json!({
                "sourceIpAddress": "10.0.0.2",
                "facility": 1,
                "severity": 5,
                "message": "text",
                "raw": "x".repeat(200_000),
            }),
            now(),
        );
        assert_eq!(
            message.and_then(|m| m.raw).map(|raw| raw.len()),
            Some(MAX_SYSLOG_RAW_LENGTH)
        );
    }

    #[test]
    fn what_is_not_a_message_is_refused() {
        for value in [
            Value::Null,
            json!([]),
            json!({}),
            json!("<14>Jan  1 00:00:00 h1 app: a line, but no message object"),
            json!({ "sourceIpAddress": "10.0.0.2", "facility": 1, "severity": 5 }),
            json!({ "sourceIpAddress": "10.0.0.2", "facility": 1, "severity": 5, "message": 12 }),
            json!({ "sourceIpAddress": 12, "facility": 1, "severity": 5, "message": "text" }),
            json!({ "sourceIpAddress": "  ", "facility": 1, "severity": 5, "message": "text" }),
            json!({ "sourceIpAddress": "10.0.0.2", "severity": 5, "message": "text" }),
            json!({ "sourceIpAddress": "10.0.0.2", "facility": null, "severity": 5, "message": "t" }),
            json!({ "sourceIpAddress": "10.0.0.2", "facility": 1, "severity": "x", "message": "t" }),
            json!({ "sourceIpAddress": "10.0.0.2", "facility": 1, "severity": "NaN", "message": "t" }),
            json!({ "sourceIpAddress": "10.0.0.2", "facility": [], "severity": 5, "message": "t" }),
        ] {
            assert_eq!(
                ProbeSyslogMessage::from_json(&value, now()),
                None,
                "{value}"
            );
        }
    }

    #[test]
    fn a_facility_or_severity_is_any_number_javascript_reads() {
        for (written, number) in [
            (json!(3), 3.0),
            (json!("3"), 3.0),
            (json!(" 3 "), 3.0),
            (json!(""), 0.0),
            (json!(true), 1.0),
            (json!("0x1F"), 31.0),
            (json!("1e1"), 10.0),
            (json!(-2.5), -2.5),
        ] {
            assert_eq!(js_number(Some(&written)), Some(number), "{written}");
        }
        for written in [
            json!("inf"),
            json!("--3"),
            json!("0x"),
            json!("3 4"),
            json!({}),
        ] {
            assert_eq!(js_number(Some(&written)), None, "{written}");
        }
        assert_eq!(
            js_number(Some(&json!("-Infinity"))),
            Some(f64::NEG_INFINITY)
        );
    }

    #[test]
    fn a_number_a_probe_sent_is_a_code_only_when_a_whole_one() {
        assert_eq!(syslog_code(23.0), Some(23));
        assert_eq!(syslog_code(-0.0), Some(0));
        for value in [3.5, -1.0, 70_000.0, f64::INFINITY] {
            assert_eq!(syslog_code(value), None, "{value}");
        }
        assert_eq!(syslog_code_byte(7.0), 7);
        assert_eq!(syslog_code_byte(300.0), u8::MAX);
        assert_eq!(syslog_code_byte(3.5), u8::MAX);
        for (value, text) in [
            (20.0, "20"),
            (-0.0, "0"),
            (3.5, "3.5"),
            (-1.0, "-1"),
            (f64::INFINITY, "Infinity"),
        ] {
            assert_eq!(syslog_code_text(value), text, "{value}");
        }
    }

    #[test]
    fn the_line_is_read_with_the_reader_every_syslog_path_shares() {
        let mut posted = message(Some(
            r#"<165>1 2026-10-13T10:11:09.003Z core-sw1 evntslog 4711 ID47 [meta sequenceId="9"] An application event"#,
        ));
        posted.hostname = Some("wrong-host".to_string());
        posted.app_name = Some("wrong-app".to_string());
        let read = ReadProbeSyslogMessage::of(&posted);
        assert_eq!(
            read,
            ReadProbeSyslogMessage {
                source_ip_address: "10.0.0.2".to_string(),
                facility: 20.0,
                severity: 5.0,
                has_priority: true,
                // The probe's reading of the time stands.
                timestamp: device_time(),
                received_at: received(),
                header_format: Some(SyslogHeaderFormat::Rfc5424),
                hostname: Some("core-sw1".to_string()),
                app_name: Some("evntslog".to_string()),
                proc_id: Some("4711".to_string()),
                msg_id: Some("ID47".to_string()),
                structured_data_raw: Some(r#"[meta sequenceId="9"]"#.to_string()),
                structured_data: HashMap::from([(
                    "meta".to_string(),
                    HashMap::from([("sequenceId".to_string(), "9".to_string())]),
                )]),
                message: "An application event".to_string(),
                content: None,
            }
        );
    }

    #[test]
    fn a_line_without_a_priority_is_given_what_a_relay_assumes() {
        let mut posted = message(Some("interface,info ether1 link down"));
        posted.facility = 9.0;
        posted.severity = 0.0;
        let read = ReadProbeSyslogMessage::of(&posted);
        assert!(!read.has_priority);
        assert_eq!((read.facility, read.severity), (1.0, 5.0));
        assert_eq!(read.header_format, Some(SyslogHeaderFormat::None));
        assert_eq!(read.message, "interface,info ether1 link down");
        // Its vendor's format may state its severity; a line with a priority keeps its own.
        assert_eq!(read.effective_severity(Some(3)), 3.0);
        assert_eq!(read.effective_severity(None), 5.0);
        assert_eq!(read.effective_severity(Some(9)), 5.0);
        let with_priority = ReadProbeSyslogMessage::of(&message(Some(
            "<190>%LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to down",
        )));
        assert_eq!(with_priority.effective_severity(Some(3)), 6.0);
    }

    #[test]
    fn the_text_after_the_header_is_kept_for_the_vendor_parsers() {
        let read = ReadProbeSyslogMessage::of(&message(Some(
            "<14>Jan  7 20:22:55 10.1.1.5 00076 ports: port 3 is now on-line",
        )));
        assert_eq!(read.hostname.as_deref(), Some("10.1.1.5"));
        assert_eq!(read.message, "ports: port 3 is now on-line");
        assert_eq!(
            read.content.as_deref(),
            Some("00076 ports: port 3 is now on-line")
        );
        assert_eq!(read.header_format, Some(SyslogHeaderFormat::Rfc3164));
        assert_eq!(read.parse_input().content, read.content.as_deref());
    }

    #[test]
    fn without_a_line_what_the_probe_read_is_used_with_its_tag_put_back() {
        let mut posted = message(None);
        posted.hostname = Some("ap-lobby".to_string());
        posted.app_name = Some("sshd".to_string());
        let read = ReadProbeSyslogMessage::of(&posted);
        assert_eq!(
            read,
            ReadProbeSyslogMessage {
                source_ip_address: "10.0.0.2".to_string(),
                facility: 23.0,
                severity: 3.0,
                has_priority: true,
                timestamp: device_time(),
                received_at: received(),
                header_format: None,
                hostname: Some("ap-lobby".to_string()),
                app_name: Some("sshd".to_string()),
                proc_id: None,
                msg_id: None,
                structured_data_raw: None,
                structured_data: HashMap::new(),
                message: "as the probe read it".to_string(),
                content: Some("sshd: as the probe read it".to_string()),
            }
        );
        assert_eq!(ReadProbeSyslogMessage::of(&message(None)).content, None);
    }

    fn resolve(
        device_offset_ms: i64,
        received_offset_ms: i64,
        format: Option<SyslogHeaderFormat>,
    ) -> ResolvedLogTime {
        resolve_log_time(at(device_offset_ms), at(received_offset_ms), format, now())
    }

    const EVERY_FORMAT: [Option<SyslogHeaderFormat>; 4] = [
        Some(SyslogHeaderFormat::Rfc3164),
        Some(SyslogHeaderFormat::Rfc5424),
        Some(SyslogHeaderFormat::None),
        // A probe too old to say which header it read.
        None,
    ];

    #[test]
    fn a_log_is_stored_when_the_probe_received_it_when_the_clocks_agree() {
        for format in EVERY_FORMAT {
            for offset in [
                -3000,
                -2000 - MAX_DEVICE_CLOCK_SKEW_MS,
                -2000 + MAX_DEVICE_CLOCK_SKEW_MS,
                -4 * 60 * 1000,
                4 * 60 * 1000,
            ] {
                assert_eq!(
                    resolve(offset, -2000, format),
                    ResolvedLogTime {
                        time: received(),
                        device_time: None
                    },
                    "{format:?} {offset}"
                );
            }
        }
    }

    #[test]
    fn a_flap_within_one_second_of_the_devices_clock_is_stored_in_the_order_it_arrived() {
        let down = resolve_log_time(
            device_time(),
            at(-2600),
            Some(SyslogHeaderFormat::Rfc3164),
            now(),
        );
        let up = resolve_log_time(
            device_time(),
            at(-2300),
            Some(SyslogHeaderFormat::Rfc3164),
            now(),
        );
        assert_eq!((up.time - down.time).num_milliseconds(), 300);
    }

    #[test]
    fn a_time_with_no_zone_hours_off_is_kept_beside_the_receive_time() {
        for format in [
            Some(SyslogHeaderFormat::Rfc3164),
            Some(SyslogHeaderFormat::None),
            None,
        ] {
            for offset in [2 * HOUR, -2 * HOUR, -400 * 24 * HOUR] {
                assert_eq!(
                    resolve(offset, -2000, format),
                    ResolvedLogTime {
                        time: received(),
                        device_time: Some(at(offset))
                    },
                    "{format:?} {offset}"
                );
            }
        }
    }

    #[test]
    fn an_old_time_that_names_its_zone_is_believed_up_to_a_week() {
        for offset in [
            -2000 - MAX_DEVICE_CLOCK_SKEW_MS - 1,
            -HOUR,
            -3 * 24 * HOUR,
            -2000 - MAX_BUFFERED_MESSAGE_AGE_MS,
        ] {
            assert_eq!(
                resolve(offset, -2000, Some(SyslogHeaderFormat::Rfc5424)),
                ResolvedLogTime {
                    time: at(offset),
                    device_time: None
                },
                "{offset}"
            );
        }
        // ...but not when it is older than a buffer can be, or in the future.
        for offset in [
            -2000 - MAX_BUFFERED_MESSAGE_AGE_MS - 1,
            -20_000 * 24 * HOUR,
            -2000 + MAX_DEVICE_CLOCK_SKEW_MS + 1,
            3 * HOUR,
        ] {
            assert_eq!(
                resolve(offset, -2000, Some(SyslogHeaderFormat::Rfc5424)),
                ResolvedLogTime {
                    time: received(),
                    device_time: Some(at(offset))
                },
                "{offset}"
            );
        }
    }

    #[test]
    fn when_the_probes_clock_is_off_the_servers_is_what_a_device_is_held_against() {
        // The probe says three hours ago; the device agrees with the server.
        assert_eq!(
            resolve(-1000, -3 * HOUR, Some(SyslogHeaderFormat::Rfc3164)),
            ResolvedLogTime {
                time: now(),
                device_time: None
            }
        );
        // The device agrees with neither.
        assert_eq!(
            resolve(2 * HOUR, -3 * HOUR, Some(SyslogHeaderFormat::Rfc3164)),
            ResolvedLogTime {
                time: now(),
                device_time: Some(at(2 * HOUR))
            }
        );
    }

    #[test]
    fn a_message_with_no_time_of_its_own_is_stored_when_it_was_received() {
        assert_eq!(
            resolve(-2000, -2000, Some(SyslogHeaderFormat::None)),
            ResolvedLogTime {
                time: received(),
                device_time: None
            }
        );
        // ...or now, when the probe's clock cannot be believed either.
        assert_eq!(
            resolve(-5 * HOUR, -5 * HOUR, Some(SyslogHeaderFormat::None)),
            ResolvedLogTime {
                time: now(),
                device_time: None
            }
        );
    }

    #[test]
    fn no_time_is_in_the_future_of_the_server_or_older_than_a_buffer_can_be() {
        for format in EVERY_FORMAT {
            for device_offset in [
                -400 * 24 * HOUR,
                -8 * 24 * HOUR,
                -HOUR,
                -1,
                0,
                1,
                HOUR,
                400 * 24 * HOUR,
            ] {
                for received_offset in [-9 * HOUR, -2000, 0, 2000, 9 * HOUR] {
                    let time = resolve(device_offset, received_offset, format).time;
                    let ahead = (time - now()).num_milliseconds();
                    assert!(
                        ahead <= MAX_DEVICE_CLOCK_SKEW_MS,
                        "{format:?} {device_offset}"
                    );
                    assert!(
                        -ahead <= MAX_BUFFERED_MESSAGE_AGE_MS + MAX_DEVICE_CLOCK_SKEW_MS,
                        "{format:?} {device_offset}"
                    );
                }
            }
        }
    }
}
