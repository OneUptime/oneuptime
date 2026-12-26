use super::*;
use chrono::{NaiveDateTime, SecondsFormat, TimeDelta};
use ou_network_events::syslog::message::parse_syslog_message_received_at;

fn otlp_attribute(record: &OtlpLogRecord, key: &str) -> Option<String> {
    record
        .attributes
        .iter()
        .find(|kv| kv.key == key)
        .and_then(|kv| match &kv.value {
            AnyValue::String(text) => Some(text.clone()),
            _ => None,
        })
}

fn at(time: &str) -> DateTime<Utc> {
    time.parse().unwrap_or_default()
}

/// When the lines of these tests came in.
fn received() -> DateTime<Utc> {
    at("2026-12-11T22:14:20Z")
}

fn row_attribute(row: &Value, key: &str) -> Option<String> {
    row["attributes"]
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The keys Node's `SyslogAttribute` names, and those this server wrote in their place.
const NODE_SYSLOG_KEYS: [&str; 13] = [
    "syslog.raw",
    "syslog.hostname",
    "syslog.appName",
    "syslog.processId",
    "syslog.messageId",
    "syslog.version",
    "syslog.priority",
    "syslog.severity.code",
    "syslog.severity.name",
    "syslog.facility.code",
    "syslog.facility.name",
    "syslog.structured.raw",
    "syslog.structured.exampleSDID_32473.iut",
];
const KEYS_NODE_NEVER_WROTE: [&str; 7] = [
    "syslog.app_name",
    "syslog.proc_id",
    "syslog.msg_id",
    "syslog.facility",
    "syslog.severity",
    "syslog.sd.exampleSDID@32473.iut",
    "syslog.sd.exampleSDID_32473.iut",
];
const RFC5424_LINE: &str = r#"<165>1 2026-12-11T22:14:15.003Z mymachine.example.com evntslog 1234 ID47 [exampleSDID@32473 iut="3" eventSource="Application"][examplePriority@32473 class="high"] An application event"#;

#[test]
fn a_syslog_line_is_stored_under_node_keys_on_both_syslog_paths(
) -> Result<(), Box<dyn std::error::Error>> {
    let msg = parse_syslog_message(RFC5424_LINE).ok_or("the line is read")?;
    assert_eq!(
        msg.structured_data_raw.as_deref(),
        Some(
            r#"[exampleSDID@32473 iut="3" eventSource="Application"][examplePriority@32473 class="high"]"#
        )
    );
    let row = syslog_to_log_row("project-1", &msg);
    let (service, _, record) =
        syslog_to_otlp_record(&msg, &SyslogReading::without_device(&msg), None, received());
    let expected = [
        ("syslog.raw", RFC5424_LINE),
        ("syslog.hostname", "mymachine.example.com"),
        ("syslog.appName", "evntslog"),
        ("syslog.processId", "1234"),
        ("syslog.messageId", "ID47"),
        ("syslog.version", "1"),
        ("syslog.priority", "165"),
        ("syslog.severity.code", "5"),
        ("syslog.severity.name", "notice"),
        ("syslog.facility.code", "20"),
        ("syslog.facility.name", "local4"),
        (
            "syslog.structured.raw",
            r#"[exampleSDID@32473 iut="3" eventSource="Application"][examplePriority@32473 class="high"]"#,
        ),
        ("syslog.structured.exampleSDID_32473.iut", "3"),
        (
            "syslog.structured.exampleSDID_32473.eventSource",
            "Application",
        ),
        ("syslog.structured.examplePriority_32473.class", "high"),
    ];
    for (key, value) in expected {
        assert_eq!(
            row_attribute(&row, key).as_deref(),
            Some(value),
            "row {key}"
        );
        assert_eq!(
            otlp_attribute(&record, key).as_deref(),
            Some(value),
            "OTLP {key}"
        );
    }
    for key in NODE_SYSLOG_KEYS {
        assert!(row_attribute(&row, key).is_some(), "row {key}");
    }
    for key in KEYS_NODE_NEVER_WROTE {
        assert_eq!(row_attribute(&row, key), None, "row {key}");
        assert_eq!(otlp_attribute(&record, key), None, "OTLP {key}");
    }
    // Notice is stored as Node stores it: Information, 10.
    assert_eq!(record.severity_number, 10);
    assert_eq!(record.severity_text, "Information");
    assert_eq!(row["severityNumber"], 10);
    assert_eq!(row["severityText"], "Information");
    // With no service header, the program names the service.
    assert_eq!(service, "evntslog");
    Ok(())
}

#[test]
fn a_posted_syslog_line_takes_its_service_as_node_named_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let named = parse_syslog_message(RFC5424_LINE).ok_or("the line is read")?;
    let reading = SyslogReading::without_device(&named);
    let (service, _, _) = syslog_to_otlp_record(&named, &reading, Some("billing"), received());
    assert_eq!(service, "billing");
    let host_only = parse_syslog_message("<13>1 2026-12-11T22:14:15Z edge-router - - - link up")
        .ok_or("the line is read")?;
    let reading = SyslogReading::without_device(&host_only);
    assert_eq!(
        syslog_to_otlp_record(&host_only, &reading, None, received()).0,
        "edge-router"
    );
    let bare = parse_syslog_message("just words").ok_or("the line is read")?;
    let reading = SyslogReading::without_device(&bare);
    let (service, _, record) = syslog_to_otlp_record(&bare, &reading, None, received());
    assert_eq!(service, "Syslog");
    // A line with no priority says no severity: Unspecified, as Node stored it.
    assert_eq!(
        (record.severity_number, record.severity_text.as_str()),
        (0, "Unspecified")
    );
    Ok(())
}

#[test]
fn each_syslog_severity_and_facility_has_node_name_and_log_severity() {
    let stored: Vec<(&str, &str, i32)> = (0..=7).map(map_syslog_severity).collect();
    assert_eq!(
        stored,
        vec![
            ("emergency", "Fatal", 21),
            ("alert", "Error", 19),
            ("critical", "Error", 18),
            ("error", "Error", 17),
            ("warning", "Warning", 13),
            ("notice", "Information", 10),
            ("informational", "Information", 9),
            ("debug", "Debug", 5),
        ]
    );
    // Each is the level word its keyword is (`SYSLOG_TO_OTEL_SEVERITY`).
    for (code, keyword) in [
        "EMERG", "ALERT", "CRIT", "ERR", "WARNING", "NOTICE", "INFO", "DEBUG",
    ]
    .iter()
    .enumerate()
    {
        let (_, text, number) = map_syslog_severity(u8::try_from(code).unwrap_or(7));
        assert_eq!(log_severity_number_from_text(keyword), number, "{keyword}");
        assert_eq!(
            canonical_severity_text_for_number(number),
            text,
            "{keyword}"
        );
    }
    assert_eq!(syslog_facility_label(4), "security");
    assert_eq!(syslog_facility_label(13), "log_audit");
    assert_eq!(syslog_facility_label(23), "local7");
    assert_eq!(syslog_facility_label(24), "unknown");
    assert_eq!(syslog_severity_label(8), "unknown");
    // Past 7 a severity names nothing, and is stored as no log severity (`mapSyslogSeverity`).
    assert_eq!(map_syslog_severity(8), ("unknown", "Unspecified", 0));
    assert_eq!(map_syslog_severity(u8::MAX), ("unknown", "Unspecified", 0));
    assert_eq!(
        syslog_structured_data_attribute_key("origin@32473", "software version"),
        "syslog.structured.origin_32473.software_version"
    );
    assert_eq!(
        syslog_structured_data_attribute_key("x", "\u{1F600}"),
        "syslog.structured.x.__"
    );
}

#[test]
fn a_cisco_line_is_the_interface_down_it_says_on_both_syslog_paths(
) -> Result<(), Box<dyn std::error::Error>> {
    let msg = parse_syslog_message(
        "<187>Dec 11 22:00:01 core-sw-1 %LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to down",
    ).ok_or("the line is read")?;
    let row = syslog_to_log_row("project-1", &msg);
    let (_, _, record) =
        syslog_to_otlp_record(&msg, &SyslogReading::without_device(&msg), None, received());
    for (key, value) in [
        ("event.domain", "network"),
        ("event.name", "interface.down"),
        ("event.kind", "problem"),
        ("event.category", "interface"),
        ("network.interface.name", "GigabitEthernet0/1"),
        ("event.device", "core-sw-1"),
        ("syslog.parser", "cisco"),
        ("syslog.vendor", "Cisco"),
        ("cisco.mnemonic", "UPDOWN"),
    ] {
        assert_eq!(
            row_attribute(&row, key).as_deref(),
            Some(value),
            "row {key}"
        );
        assert_eq!(
            otlp_attribute(&record, key).as_deref(),
            Some(value),
            "otlp {key}"
        );
    }
    // What ingest read of the header stays its own.
    assert_eq!(
        row_attribute(&row, "syslog.hostname").as_deref(),
        Some("core-sw-1")
    );
    assert_eq!(
        otlp_attribute(&record, "host.name").as_deref(),
        Some("core-sw-1")
    );
    Ok(())
}

#[test]
fn an_sshd_line_names_who_failed_to_sign_in_and_from_where(
) -> Result<(), Box<dyn std::error::Error>> {
    let msg = parse_syslog_message(
        "<38>1 2026-12-11T22:00:00Z gw-1 sshd 4321 - - Failed password for invalid user admin from 192.0.2.10 port 51234 ssh2",
    ).ok_or("the line is read")?;
    let row = syslog_to_log_row("project-1", &msg);
    for (key, value) in [
        ("event.name", "auth.login_failed"),
        ("user.name", "admin"),
        ("client.address", "192.0.2.10"),
        ("network.protocol.name", "ssh"),
        ("event.device", "gw-1"),
        ("syslog.parser", "linux"),
    ] {
        assert_eq!(row_attribute(&row, key).as_deref(), Some(value), "{key}");
    }
    assert_eq!(row_attribute(&row, "syslog.vendor"), None);
    Ok(())
}

/// The time a device wrote as `written` in `year`.
fn device_time(year: i32, written: &str) -> DateTime<Utc> {
    NaiveDateTime::parse_from_str(&format!("{year} {written}"), "%Y %b %e %H:%M:%S")
        .map(|time| time.and_utc())
        .unwrap_or_default()
}

/// A time that names no zone is believed only near the time the line came in (#18804).
#[test]
fn a_posted_line_is_stored_at_its_own_time_or_when_it_came_in(
) -> Result<(), Box<dyn std::error::Error>> {
    let stored = |line: &str, received_at: DateTime<Utc>| {
        let msg = parse_syslog_message_received_at(line, received_at).ok_or("not read")?;
        let reading = SyslogReading::without_device(&msg);
        let (_, _, record) = syslog_to_otlp_record(&msg, &reading, None, received_at);
        let beside = otlp_attribute(&record, "syslog.deviceTime");
        Ok::<_, &str>((record.time_unix_nano, beside))
    };
    let line = |written: &str| format!("<14>{written} fw-1 app: the link is down");
    // Up to five minutes apart, also across a new year and the end of a leap day.
    for (written, received_at, year) in [
        ("Dec 31 23:59:58", "2027-01-01T00:00:03Z", 2026),
        ("Jan  1 00:01:00", "2026-12-31T23:59:30Z", 2027),
        ("Feb 29 23:58:00", "2028-03-01T00:01:00Z", 2028),
        ("Feb  5 17:32:18", "2026-02-05T17:37:18Z", 2026),
    ] {
        let own = datetime_to_unix_nano(device_time(year, written));
        let stored = stored(&line(written), at(received_at))?;
        assert_eq!(stored, (own, None), "{written} at {received_at}");
    }
    // Further apart: a clock that is wrong, and local times east and west of UTC.
    for (written, received_at, year) in [
        ("Feb  5 17:32:18", "2026-02-05T17:37:19Z", 2026),
        ("Jan  1 08:15:00", "2026-12-31T23:15:02Z", 2027),
        ("Dec 31 16:00:05", "2027-01-01T00:00:06Z", 2026),
    ] {
        let beside = device_time(year, written).to_rfc3339_opts(SecondsFormat::Millis, true);
        let received_at = at(received_at);
        let stored = stored(&line(written), received_at)?;
        let expected = (datetime_to_unix_nano(received_at), Some(beside));
        assert_eq!(stored, expected, "{written} at {received_at}");
    }
    // A time that names its zone is the line's own, however long the line was held back. A line
    // without a time has the one it came in at.
    let received_at = at("2027-01-03T00:00:00Z");
    for (header, time) in [
        ("1 2026-12-31T21:00:00+09:00", at("2026-12-31T12:00:00Z")),
        ("1 -", received_at),
    ] {
        let line = format!("<14>{header} fw-1 app - - - the link is down");
        let expected = (datetime_to_unix_nano(time), None);
        assert_eq!(stored(&line, received_at)?, expected, "{line}");
    }
    // The row a listener stores says the same.
    let ahead = Utc::now() + TimeDelta::hours(9);
    let msg = parse_syslog_message(&line(&ahead.format("%b %e %H:%M:%S").to_string()));
    let row = syslog_to_log_row("project-1", &msg.ok_or("not read")?);
    let beside = ahead.format("%Y-%m-%dT%H:%M:%S.000Z").to_string();
    assert_eq!(row_attribute(&row, "syslog.deviceTime"), Some(beside));
    Ok(())
}

#[test]
fn a_cef_severity_counts_only_for_a_line_without_a_priority(
) -> Result<(), Box<dyn std::error::Error>> {
    let bare = parse_syslog_message("CEF:0|Acme|FW|1.0|100|Blocked|8|src=1.2.3.4")
        .ok_or("the line is read")?;
    let (_, _, record) = syslog_to_otlp_record(
        &bare,
        &SyslogReading::without_device(&bare),
        None,
        received(),
    );
    // CEF 8 is an error (syslog 3).
    assert_eq!(record.severity_number, 17);
    assert_eq!(
        otlp_attribute(&record, "cef.vendor").as_deref(),
        Some("Acme")
    );
    assert_eq!(
        otlp_attribute(&record, "cef.src").as_deref(),
        Some("1.2.3.4")
    );
    assert_eq!(
        otlp_attribute(&record, "syslog.parser").as_deref(),
        Some("cef")
    );
    assert_eq!(otlp_attribute(&record, "event.domain"), None);
    let row = syslog_to_log_row("project-1", &bare);
    assert_eq!(
        row_attribute(&row, "syslog.severity.code").as_deref(),
        Some("3")
    );

    // The priority says informational: the line's own CEF severity does not change it.
    let with_priority = parse_syslog_message(
        "<134>1 2026-12-11T22:00:00Z fw1 auth - - - CEF:0|Acme|FW|1.0|100|Blocked|8|src=1.2.3.4",
    )
    .ok_or("the line is read")?;
    let (_, _, record) = syslog_to_otlp_record(
        &with_priority,
        &SyslogReading::without_device(&with_priority),
        None,
        received(),
    );
    assert_eq!(record.severity_number, 9);
    Ok(())
}

#[test]
fn a_line_no_parser_knows_is_stored_as_it_came() -> Result<(), Box<dyn std::error::Error>> {
    let msg = parse_syslog_message("<14>Dec 11 22:00:01 app-1 billing: invoice 42 sent")
        .ok_or("the line is read")?;
    let row = syslog_to_log_row("project-1", &msg);
    let keys: Vec<&String> = row["attributes"]
        .as_object()
        .map(|attributes| attributes.keys().collect())
        .unwrap_or_default();
    assert!(
        keys.iter()
            .all(|key| !key.starts_with("event.") && *key != "syslog.parser"),
        "{keys:?}"
    );
    Ok(())
}

#[test]
fn mqtt_auth_secrets_are_redacted_in_debug() {
    let pkt = MqttPacket::Connect {
        client_id: "device-1".to_string(),
        username: Some("mqtt-secret-user".to_string()),
        password: Some(b"mqtt-secret-pass".to_vec()),
        will: None,
        keep_alive: 60,
    };
    let pkt_dbg = format!("{pkt:?}");
    assert!(pkt_dbg.contains("[REDACTED]"));
    assert!(!pkt_dbg.contains("mqtt-secret"));
    assert!(!pkt_dbg.contains(&format!("{:?}", b"mqtt-secret-pass")));

    let auth = MqttSessionAuth::ServerKey {
        project_id: "proj-1".to_string(),
        key_id: "key-1".to_string(),
        secret_digest: "deadbeefsecret123456".to_string(),
    };
    let auth_dbg = format!("{auth:?}");
    assert!(auth_dbg.contains("[REDACTED]"));
    assert!(!auth_dbg.contains("deadbeefsecret123456"));

    let dev = MqttSessionAuth::Device {
        project_id: "proj-1".to_string(),
        credential_id: "cred-1".to_string(),
        fleet_name: "fleet-a".to_string(),
        external_id: "ext-1".to_string(),
        secret_digest: "device-secret-digest-999".to_string(),
    };
    let dev_dbg = format!("{dev:?}");
    assert!(dev_dbg.contains("[REDACTED]"));
    assert!(!dev_dbg.contains("device-secret-digest-999"));
}
