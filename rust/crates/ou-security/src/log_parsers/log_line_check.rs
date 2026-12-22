//! What pasted log lines become (`SecurityLogLineCheck.ts`): the events the log scan would make
//! of them, read by the scan's own parsers with the project's own trust, so a person setting up
//! their logs is shown what Security Events will show - not a second reading of the line.

use super::client_address_trust::{read_forwarded_by, TrustedProxies};
use super::js::{js_prefix, js_trim};
use super::json;
use super::sensitive_file_answers::{judge_sensitive_file_answers, keep_sensitive_file_outcomes};
use super::{parse_security_log_line, SecurityLogLine};
use crate::normalized_event::{NormalizedEvent, StoredTimeRange};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};

/// The lines of a paste that are read.
pub const MAX_CHECKED_LINES: usize = 20;
/// The events that are shown; how many more there were is said.
pub const MAX_SHOWN_EVENTS: usize = 5;
/// The text that is read, in UTF-16 units.
pub const MAX_CHECKED_TEXT_LENGTH: usize = 300 * 1024;

/// The lines of a paste (`splitPastedLogLines`): a JSON record is one, however many lines it was
/// pasted across; any other text is read line by line, the first twenty.
pub fn split_pasted_log_lines(text: &str) -> Vec<String> {
    let trimmed = js_trim(js_prefix(text, MAX_CHECKED_TEXT_LENGTH));
    if trimmed.starts_with(['{', '[']) {
        if let Some(record) = json::parse(trimmed) {
            return vec![json::stringify(&record)];
        }
    }
    trimmed
        .split('\n')
        .map(js_trim)
        .filter(|line| !line.is_empty())
        .take(MAX_CHECKED_LINES)
        .map(str::to_owned)
        .collect()
}

/// What a paste became.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CheckedLogLines {
    /// The lines read.
    pub lines_read: usize,
    /// The events they made.
    pub event_count: usize,
    /// The first of them.
    pub events: Vec<NormalizedEvent>,
}

impl CheckedLogLines {
    /// The proxies the shown events' addresses came through, each once, in the order the events
    /// say them.
    pub fn proxies(&self) -> Vec<String> {
        let mut proxies: Vec<String> = Vec::new();
        for address in self
            .events
            .iter()
            .flat_map(|event| read_forwarded_by(&event.attributes))
        {
            if !proxies.contains(&address) {
                proxies.push(address);
            }
        }
        proxies
    }
}

/// Reads a paste as the log scan reads the project's logs (`checkSecurityLogLines`), at `now`.
pub fn check_security_log_lines(
    text: &str,
    trusted_proxies: &TrustedProxies,
    now: DateTime<Utc>,
) -> CheckedLogLines {
    let lines = split_pasted_log_lines(text);
    let lines_read = lines.len();
    let parsed = lines
        .into_iter()
        .flat_map(|body| {
            parse_security_log_line(&SecurityLogLine {
                body,
                time: now,
                trusted_proxies: Some(trusted_proxies.clone()),
                ..SecurityLogLine::default()
            })
        })
        .collect();
    let mut events = judge_sensitive_file_answers(parsed, None);
    keep_sensitive_file_outcomes(&mut events);
    let event_count = events.len();
    events.truncate(MAX_SHOWN_EVENTS);
    CheckedLogLines {
        lines_read,
        event_count,
        events,
    }
}

fn iso(time: DateTime<Utc>) -> Value {
    Value::String(time.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// An event as the check answers it (`checkedEventToJSON`): every field by Node's name for it,
/// without the other ids it may be stored under.
pub fn checked_event_to_json(event: &NormalizedEvent) -> Value {
    let mut fields = Map::new();
    for (key, value) in [
        ("time", iso(event.time)),
        ("eventUid", json!(event.event_uid)),
        ("categoryUid", json!(event.category_uid)),
        ("categoryName", json!(event.category_name)),
        ("classUid", json!(event.class_uid)),
        ("className", json!(event.class_name)),
        ("activityName", json!(event.activity_name)),
        ("severityId", json!(event.severity_id)),
        ("severityName", json!(event.severity_name)),
        ("statusName", json!(event.status_name)),
        ("message", json!(event.message)),
        ("vendorName", json!(event.vendor_name)),
        ("productName", json!(event.product_name)),
        ("ruleId", json!(event.rule_id)),
        ("ruleName", json!(event.rule_name)),
        ("mitreTactics", json!(event.mitre_tactics)),
        ("mitreTechniques", json!(event.mitre_techniques)),
        ("principalUser", json!(event.principal_user)),
        ("principalHost", json!(event.principal_host)),
        ("principalIp", json!(event.principal_ip)),
        ("principalProcess", json!(event.principal_process)),
        ("processName", json!(event.process_name)),
        ("processPath", json!(event.process_path)),
        ("processCommandLine", json!(event.process_command_line)),
        ("parentProcessName", json!(event.parent_process_name)),
        ("parentProcessPath", json!(event.parent_process_path)),
        (
            "parentProcessCommandLine",
            json!(event.parent_process_command_line),
        ),
        ("targetUser", json!(event.target_user)),
        ("targetHost", json!(event.target_host)),
        ("targetIp", json!(event.target_ip)),
        ("targetPort", json!(event.target_port)),
        ("targetResource", json!(event.target_resource)),
        ("observables", json!(event.observables)),
        ("attributes", Value::Object(event.attributes.clone())),
    ] {
        fields.insert(key.to_owned(), value);
    }
    for (key, value) in [
        ("traceId", &event.trace_id),
        ("spanId", &event.span_id),
        ("sessionId", &event.session_id),
        ("requestOutcome", &event.request_outcome),
    ] {
        if let Some(text) = value {
            fields.insert(key.to_owned(), json!(text));
        }
    }
    match &event.stored_time_range {
        StoredTimeRange::Undefined => {}
        StoredTimeRange::Anywhere => {
            fields.insert("storedTimeRange".to_owned(), Value::Null);
        }
        StoredTimeRange::Between {
            start_time,
            end_time,
        } => {
            fields.insert(
                "storedTimeRange".to_owned(),
                json!({ "startTime": iso(*start_time), "endTime": iso(*end_time) }),
            );
        }
    }
    Value::Object(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_parsers::{
        to_trusted_proxies, SecurityLogFormat, SECURITY_LOG_FORMAT_ATTRIBUTE,
    };

    const CEF: &str = "CEF:0|Security|threatmanager|1.0|100|worm successfully stopped|10|src=10.0.0.1 dst=2.1.2.2 spt=1232";
    const SSH: &str = "Oct 30 10:15:00 web-1 sshd[1234]: Failed password for invalid user admin from 203.0.113.9 port 51515 ssh2";

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_795_780_800, 0).unwrap_or_default()
    }

    /// A SQL injection, written behind `first`, forwarded for `forwarded_for`.
    fn injection(first: &str, forwarded_for: &str) -> String {
        format!(
            r#"{first} - - [10/Oct/2026:13:55:36 +0000] "GET /?id=1' OR '1'='1 HTTP/1.1" 200 512 "-" "curl/8.0" "{forwarded_for}""#
        )
    }

    fn trusting(list: &str, reads_access_log_forwarded_for: bool) -> TrustedProxies {
        TrustedProxies {
            reads_access_log_forwarded_for: Some(reads_access_log_forwarded_for),
            trusts_private_addresses: Some(true),
            ..to_trusted_proxies(list)
        }
    }

    fn formats(checked: &CheckedLogLines) -> Vec<&str> {
        checked
            .events
            .iter()
            .filter_map(|event| {
                event
                    .attributes
                    .get(SECURITY_LOG_FORMAT_ATTRIBUTE)?
                    .as_str()
            })
            .collect()
    }

    #[test]
    fn a_json_record_is_one_line_and_other_text_is_read_line_by_line() {
        assert_eq!(
            split_pasted_log_lines("{\n  \"a\": 1,\n  \"b\": [ 2 ]\n}\n"),
            [r#"{"a":1,"b":[2]}"#]
        );
        // What only looks like a record is read as lines.
        assert_eq!(split_pasted_log_lines("{ a\n b }"), ["{ a", "b }"]);

        let checked = check_security_log_lines(
            &format!("{CEF}\n\n{SSH}\n"),
            &TrustedProxies::default(),
            now(),
        );
        assert_eq!(checked.lines_read, 2);
        assert_eq!(
            formats(&checked),
            [
                SecurityLogFormat::Cef.as_str(),
                SecurityLogFormat::SshSignIn.as_str()
            ]
        );
    }

    #[test]
    fn a_long_paste_is_read_for_its_first_lines_and_an_empty_one_is_no_line() {
        let many: Vec<String> = (0..50).map(|index| format!("line {index}")).collect();
        let lines = split_pasted_log_lines(&many.join("\n"));
        assert_eq!((lines.len(), lines[0].as_str()), (20, "line 0"));

        let long = format!("{}tail-never-read", "a".repeat(MAX_CHECKED_TEXT_LENGTH));
        assert!(!split_pasted_log_lines(&long).concat().contains("tail"));

        for empty in ["", "  \n\t\n "] {
            assert!(split_pasted_log_lines(empty).is_empty());
        }
    }

    #[test]
    fn past_the_events_shown_it_says_how_many_there_were() {
        let checked = check_security_log_lines(
            &[SSH; MAX_SHOWN_EVENTS + 2].join("\n"),
            &TrustedProxies::default(),
            now(),
        );
        assert_eq!(
            (checked.event_count, checked.events.len()),
            (MAX_SHOWN_EVENTS + 2, MAX_SHOWN_EVENTS)
        );
        let everyday =
            r#"10.0.0.4 - - [30/Oct/2026:10:00:00 +0000] "GET /index.html HTTP/1.1" 200 512"#;
        assert_eq!(
            check_security_log_lines(everyday, &TrustedProxies::default(), now()),
            CheckedLogLines {
                lines_read: 1,
                ..CheckedLogLines::default()
            }
        );
    }

    #[test]
    fn a_line_names_the_client_a_trusted_proxy_forwarded_and_the_proxies_it_came_through() {
        let line = injection("10.0.0.5", "198.51.100.7");
        for (reads_forwarded_for, client, proxies) in [
            (true, "198.51.100.7", vec!["10.0.0.5"]),
            (false, "10.0.0.5", vec![]),
        ] {
            let checked =
                check_security_log_lines(&line, &trusting("", reads_forwarded_for), now());
            assert_eq!(checked.events.len(), 1);
            assert_eq!(checked.events[0].principal_ip, client);
            assert_eq!(checked.proxies(), proxies);
        }
        // A first field nobody trusts is the client, whatever the header claims.
        let forged = injection("203.0.113.50", "192.0.2.44");
        let checked = check_security_log_lines(&forged, &trusting("203.0.113.10", true), now());
        assert_eq!(checked.events[0].principal_ip, "203.0.113.50");
        assert!(checked.proxies().is_empty());
        // Two lines through one proxy name it once.
        let two = [line.as_str(), line.as_str()].join("\n");
        let checked = check_security_log_lines(&two, &trusting("", true), now());
        assert_eq!((checked.events.len(), checked.proxies().len()), (2, 1));
    }

    #[test]
    fn an_event_is_answered_by_the_names_the_dashboard_reads() {
        let checked = check_security_log_lines(SSH, &TrustedProxies::default(), now());
        let answered = checked_event_to_json(&checked.events[0]);
        assert_eq!(answered["principalIp"], "203.0.113.9");
        assert_eq!(answered["principalUser"], "admin");
        assert!(answered["time"]
            .as_str()
            .is_some_and(|time| time.ends_with('Z')));
        assert_eq!(
            answered["attributes"][SECURITY_LOG_FORMAT_ATTRIBUTE],
            SecurityLogFormat::SshSignIn.as_str()
        );
        assert!(answered.get("eventUidAliases").is_none());
        assert!(answered.get("requestOutcome").is_none());
    }
}
