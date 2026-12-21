//! Every syslog sample Node's suites hold its vendor parsers to
//! (`packages/Common/Tests/Helpers/SyslogVendorSamples.ts`), with what Node's
//! `SyslogEventNormalizer.readLine` made of it: the header it read (message, content, host name,
//! program) and the normalized message. `tests/fixtures/node_syslog_samples.json` was written by
//! running Node's own code over the samples (`readLine` with each sample's device vendor), so
//! the Rust normalizer is held to Node's answers, attribute for attribute: every sample, of
//! every vendor's parser, of CEF, and lines no parser knows.

use ou_network_events::event_type::NetworkEventType;
use ou_network_events::snmp_trap::snmp_trap_interface_label;
use ou_network_events::syslog::catalog::{parser, vendors, SYSLOG_VENDOR_PARSERS};
use ou_network_events::syslog::cef::{
    cap_value, cef_severity_to_syslog_severity, find_cef_start, parse_cef, unescape_header_field,
};
use ou_network_events::syslog::key_value::{
    parse_key_value_pairs, resolve_key_value_parser_options, MAX_KEY_VALUE_INPUT_LENGTH,
    MAX_KEY_VALUE_KEY_LENGTH, MAX_KEY_VALUE_PAIRS, MAX_KEY_VALUE_VALUE_LENGTH,
};
use ou_network_events::syslog::message::{parse_syslog_message, SyslogHeaderFormat};
use ou_network_events::syslog::normalizer::normalize;
use ou_network_events::syslog::structured_data::read_structured_data;
use ou_network_events::syslog::vendor::{
    compile, has_key_value_pair, rule, SyslogParseContext, SyslogParseInput, SyslogParserId,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

const FIXTURE: &str = include_str!("fixtures/node_syslog_samples.json");

/// Whether Rust has the parser Node named (`null` for none).
fn is_ported(parser_id: &Value) -> bool {
    match parser_id {
        Value::Null => true,
        Value::String(id) => {
            id == "cef"
                || SYSLOG_VENDOR_PARSERS
                    .iter()
                    .any(|parser| parser.id.as_str() == id)
        }
        _ => false,
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn identity_as_node_writes_it(
    identity: &ou_network_events::syslog::vendor::SyslogDeviceIdentity,
) -> Value {
    let mut map = Map::new();
    for (key, value) in [
        ("hostname", &identity.hostname),
        ("serialNumber", &identity.serial_number),
        ("macAddress", &identity.mac_address),
        ("ipAddress", &identity.ip_address),
    ] {
        if let Some(value) = value {
            map.insert(key.to_string(), json!(value));
        }
    }
    if identity.managed_device {
        map.insert("managedDevice".to_string(), json!(true));
    }
    Value::Object(map)
}

#[test]
fn every_parser_reads_every_sample_as_node_did() -> Result<(), Box<dyn std::error::Error>> {
    let samples: Vec<Value> = serde_json::from_str(FIXTURE)?;
    let mut compared = 0usize;
    let mut rules_hit: BTreeSet<(String, u64)> = BTreeSet::new();
    let mut mismatches = Vec::new();

    for sample in &samples {
        let name = text(sample, "name").unwrap_or("?");
        let (Some(input), Some(node)) = (sample.get("input"), sample.get("normalized")) else {
            continue;
        };
        if !is_ported(&node["parserId"]) {
            continue;
        }
        compared += 1;
        let rust = normalize(
            &SyslogParseInput {
                message: text(input, "message").unwrap_or(""),
                content: text(input, "content"),
                hostname: text(input, "hostname"),
                app_name: text(input, "appName"),
            },
            text(sample, "deviceVendor"),
        );
        let ours = json!({
            "parserId": rust.parser_id.map(|id| id.as_str()),
            "vendor": rust.vendor,
            "eventName": rust.event.map(|event| event.as_str()),
            "ruleIndex": rust.rule_index,
            "attributes": Value::Object(rust.attributes.clone()),
            "identity": identity_as_node_writes_it(&rust.identity),
            "headerHostname": rust.header_hostname,
            "severity": rust.severity,
        });
        if &ours != node {
            mismatches.push(format!("{name}:\n  node: {node}\n  rust: {ours}"));
        }
        if let (Some(parser), Some(index)) = (text(node, "parserId"), node["ruleIndex"].as_u64()) {
            rules_hit.insert((parser.to_string(), index));
        }
    }

    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    // Every sample Node read is compared: Rust has each of Node's parsers.
    let read = samples
        .iter()
        .filter(|sample| sample.get("normalized").is_some())
        .count();
    assert_eq!(compared, read);
    assert_eq!(read, 187);

    // Every rule of a ported parser is held to a sample, as Node's SyslogVendorRules suite did.
    for parser in SYSLOG_VENDOR_PARSERS {
        for index in 0..parser.rules.len() {
            assert!(
                rules_hit.contains(&(parser.id.as_str().to_string(), index as u64)),
                "{} rule {index} has no sample",
                parser.id.as_str()
            );
        }
    }
    Ok(())
}

#[test]
fn key_value_parser_options_and_edge_cases_match_node() {
    assert!(resolve_key_value_parser_options(Some(""), None).is_err());
    assert!(resolve_key_value_parser_options(Some("123456789"), None).is_err());
    assert!(resolve_key_value_parser_options(Some("\""), None).is_err());
    assert!(resolve_key_value_parser_options(Some("'"), None).is_err());
    assert!(resolve_key_value_parser_options(Some("\\"), None).is_err());
    assert!(resolve_key_value_parser_options(None, Some("   ")).is_err());
    assert!(resolve_key_value_parser_options(Some(":"), Some(":")).is_err());
    assert!(resolve_key_value_parser_options(Some("::"), Some(":")).is_err());
    assert!(resolve_key_value_parser_options(Some(":"), Some("::")).is_err());
    assert_eq!(
        resolve_key_value_parser_options(Some(","), Some(":")).ok(),
        Some((Some(",".to_string()), ":".to_string()))
    );

    // Invalid options, empty, or oversized input yield empty pairs.
    assert!(parse_key_value_pairs("a=1", Some("="), Some("=")).is_empty());
    assert!(parse_key_value_pairs("", None, None).is_empty());
    let oversized = "a=1 ".repeat(MAX_KEY_VALUE_INPUT_LENGTH / 4 + 2);
    assert!(parse_key_value_pairs(&oversized, None, None).is_empty());

    // Custom pair & kv delimiters with spaces, trailing delimiter, free text, prefix-stripped keys,
    // invalid keys, duplicate keys, quoted escapes, and unclosed trailing quote.
    let pairs = parse_key_value_pairs(
        r#"  , free_token , <30>device_name : "fw\"1\\a" , 123:bad , :empty , dup:first , dup:second , raw :  hello world  , unclosed : "tail  "#,
        Some(","),
        Some(":"),
    );
    assert_eq!(
        pairs,
        vec![
            ("device_name".to_string(), r#"fw"1\a"#.to_string()),
            ("dup".to_string(), "first".to_string()),
            ("raw".to_string(), "hello world".to_string()),
            ("unclosed".to_string(), "tail  ".to_string()),
        ]
    );

    // Oversized key is skipped; value > MAX_KEY_VALUE_VALUE_LENGTH is capped safely at surrogate boundary.
    let long_key = format!("{}=1 ok=2", "k".repeat(MAX_KEY_VALUE_KEY_LENGTH + 1));
    assert_eq!(
        parse_key_value_pairs(&long_key, None, None),
        vec![("ok".to_string(), "2".to_string())]
    );
    let surrogate_edge = format!(
        "v={}\u{1F600}tail",
        "a".repeat(MAX_KEY_VALUE_VALUE_LENGTH - 1)
    );
    let capped = parse_key_value_pairs(&surrogate_edge, None, None);
    assert_eq!(capped.len(), 1);
    assert_eq!(capped[0].1.len(), MAX_KEY_VALUE_VALUE_LENGTH - 1);

    // Pair count capped at MAX_KEY_VALUE_PAIRS.
    let many = (0..(MAX_KEY_VALUE_PAIRS + 20))
        .map(|i| format!("k{i}={i}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        parse_key_value_pairs(&many, None, None).len(),
        MAX_KEY_VALUE_PAIRS
    );
}

#[test]
fn syslog_message_and_structured_data_parsers_cover_rfc_and_lenient_paths() {
    assert_eq!(SyslogHeaderFormat::Rfc5424.as_str(), "rfc5424");
    assert_eq!(SyslogHeaderFormat::Rfc3164.as_str(), "rfc3164");
    assert_eq!(SyslogHeaderFormat::None.as_str(), "none");
    assert!(parse_syslog_message("").is_none());
    assert!(parse_syslog_message("   ").is_none());

    // RFC 5424 with escaped SD values, unquoted SD value, trailing space, BOM, and NILVALUE timestamp.
    let p5424 = parse_syslog_message(
        "<165>1 NILVALUE host app 42 ID1 [meta@1 a=\"x\\\"y\\\\z\\]\" b=unquoted ][empty ] \u{feff}BOM hello world",
    );
    assert!(p5424.is_some());
    if let Some(m) = p5424 {
        assert_eq!(m.message, "hello world");
        assert_eq!(m.timestamp, None);
        assert_eq!(
            m.structured_data
                .get("meta@1")
                .and_then(|p| p.get("a"))
                .map(String::as_str),
            Some("x\"y\\z]")
        );
        assert_eq!(
            m.structured_data
                .get("meta@1")
                .and_then(|p| p.get("b"))
                .map(String::as_str),
            Some("unquoted")
        );
    }

    // RFC 5424 with plain message (no `[` and no `-`) and unclosed SD.
    let plain5424 = parse_syslog_message("<134>1 2026-06-15T12:00:00Z host app - - plain body");
    assert_eq!(
        plain5424.as_ref().map(|m| m.message.as_str()),
        Some("plain body")
    );
    let unclosed5424 = parse_syslog_message("<134>1 2026-06-15T12:00:00Z host app - - [id@1 k=\"v");
    assert!(unclosed5424.is_some());

    // RFC 3164 across all 12 months, CEF after timestamp, tag-only (colon in first token),
    // empty PID `app[]`, single-token remainder, and malformed time fallback.
    for mon in [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ] {
        let line = format!("<34>{mon}  5 08:09:10 sw1 sshd[123]: accepted");
        let parsed = parse_syslog_message(&line);
        assert!(
            parsed.as_ref().and_then(|m| m.timestamp).is_some(),
            "month {mon}"
        );
    }
    let cef_3164 =
        parse_syslog_message("<134>Oct 11 22:14:15 CEF:0|Vendor|Prod|1|100|Evt|5|src=1.2.3.4");
    assert!(cef_3164.as_ref().is_some_and(|m| m.hostname.is_none()));
    let colon_tag = parse_syslog_message("<134>Oct 11 22:14:15 sshd[]: empty pid msg");
    assert_eq!(
        colon_tag.as_ref().and_then(|m| m.app_name.as_deref()),
        Some("sshd")
    );
    let single_word = parse_syslog_message("<134>Oct 11 22:14:15 lonelyhost");
    assert_eq!(
        single_word.as_ref().and_then(|m| m.hostname.as_deref()),
        Some("lonelyhost")
    );
    assert_eq!(single_word.as_ref().map(|m| m.message.as_str()), Some(""));
    let bad_time = parse_syslog_message("<134>Oct 11 99:99:999 host msg");
    assert!(bad_time.as_ref().is_some_and(|m| m.timestamp.is_none()));

    // Structured data edge & lenient recovery paths
    assert!(read_structured_data("no-bracket").params.is_empty());
    assert!(read_structured_data("[unclosed a=\"1\"").close.is_none());
    assert!(read_structured_data("[id@1 ").close.is_none());
    assert!(read_structured_data("[id@1 a=1\"b\"=\"2\"]")
        .close
        .is_some());
    let non_special_escape = read_structured_data(r#"[id@1 path="C:\temp\file"]"#);
    assert_eq!(non_special_escape.params.len(), 1);
    assert_eq!(non_special_escape.params[0].value, r"C:\temp\file");
    // `[` inside unquoted value triggers lenient bracket-depth recovery, plus malformed tokens,
    // escaped quotes, trailing backslash, and unclosed quote in lenient mode.
    let lenient = read_structured_data(
        r#"[id@1 junk a=foo[bar] ok="x\"y\\z\q" unquoted=val trailing="cut\]"#,
    );
    assert!(lenient.close.is_some());
    assert!(lenient
        .params
        .iter()
        .any(|p| p.name == "ok" && p.value == r#"x"y\z\q"#));
    assert!(lenient
        .params
        .iter()
        .any(|p| p.name == "unquoted" && p.value == "val"));
    let lenient_unclosed = read_structured_data(r#"[id@1 [inner] bad="unclosed]"#);
    assert!(lenient_unclosed.close.is_some());
}

#[test]
fn cef_catalog_vendors_and_snmp_trap_varbind_edges_are_covered() {
    assert!(find_cef_start("CEF:nope").is_none());
    assert!(find_cef_start(&format!("{}CEF:0|a|b|c|d|e|1|", "x".repeat(600))).is_none());
    assert_eq!(cap_value("abcd\u{1F600}", 5), "abcd");
    assert_eq!(unescape_header_field(r"a\|b\\c\x"), r"a|b\c\x");

    for (sev, expected) in [
        ("0", Some(6)),
        ("3", Some(6)),
        ("4", Some(4)),
        ("6", Some(4)),
        ("7", Some(3)),
        ("9", Some(2)),
        ("10", Some(2)),
        ("low", Some(6)),
        ("medium", Some(4)),
        ("high", Some(3)),
        ("very-high", Some(2)),
        ("very high", Some(2)),
        ("bogus", None),
    ] {
        assert_eq!(cef_severity_to_syslog_severity(sev), expected, "sev={sev}");
    }

    let cef = parse_cef(
        r"CEF:0|Ven\|dor\\1|Prod|1.0|100|Event|high|msg=line1\nline2\r\=pipe\|\\ok\z name=override __proto__=bad msg=dup",
    );
    assert!(cef.is_some());
    if let Some(c) = cef {
        assert_eq!(c.device_vendor, r"Ven|dor\1");
        assert!(c
            .extensions
            .iter()
            .any(|(k, v)| k == "msg" && v == "line1\nline2\r=pipe|\\ok\\z"));
    }

    // Catalog lookups & normalizer edge cases
    assert!(parser(SyslogParserId::Cisco).is_some());
    assert!(!vendors().is_empty());
    let empty_norm = normalize(
        &SyslogParseInput {
            message: "",
            content: None,
            hostname: None,
            app_name: None,
        },
        None,
    );
    assert!(!empty_norm.is_network_event());
    let cef_norm = normalize(
        &SyslogParseInput {
            message: "CEF:0||Prod|1.0|100|HeaderName|5|name=dup customKey=val",
            content: None,
            hostname: Some("h1"),
            app_name: None,
        },
        None,
    );
    assert!(cef_norm.vendor.is_none());
    assert_eq!(
        cef_norm.attributes.get("cef.name").and_then(Value::as_str),
        Some("HeaderName")
    );
    assert_eq!(
        cef_norm
            .attributes
            .get("cef.customKey")
            .and_then(Value::as_str),
        Some("val")
    );

    // Aruba AOS-CX all severities
    for (word, sev) in [
        ("EMER", 0),
        ("ALERT", 1),
        ("CRIT", 2),
        ("ERR", 3),
        ("WARN", 4),
        ("NOTICE", 5),
        ("INFO", 6),
        ("DEBUG", 7),
    ] {
        let line = format!("Event|100|LOG_{word}|||Interface 1/1/1 is down");
        let n = normalize(
            &SyslogParseInput {
                message: &line,
                content: None,
                hostname: None,
                app_name: None,
            },
            None,
        );
        assert_eq!(n.severity, Some(sev), "aruba {word}");
    }

    // Extreme EXOS all severities + fallback app_name component
    for (word, sev) in [
        ("Crit", 2),
        ("Erro", 3),
        ("Warn", 4),
        ("Noti", 5),
        ("Info", 6),
        ("Summ", 7),
        ("Verb", 7),
        ("Data", 7),
    ] {
        let line = format!("<{word}> Port 1:1 link UP");
        let n = normalize(
            &SyslogParseInput {
                message: &line,
                content: None,
                hostname: None,
                app_name: Some("vlan"),
            },
            None,
        );
        assert_eq!(n.severity, Some(sev), "exos {word}");
        assert_eq!(
            n.attributes
                .get("extreme.component")
                .and_then(Value::as_str),
            Some("vlan")
        );
    }

    // Extreme VOSS all severities + slot
    for (word, sev) in [
        ("EMERGENCY", 0),
        ("FATAL", 0),
        ("ALERT", 1),
        ("CRITICAL", 2),
        ("ERROR", 3),
        ("WARNING", 4),
        ("NOTICE", 5),
        ("INFO", 6),
        ("DEBUG", 7),
    ] {
        let line = format!(
            "CP1 [06/15/26 12:00:00.000:UTC] 0x00010539 00000000 GlobalRouter HW {word} Fan failed"
        );
        let n = normalize(
            &SyslogParseInput {
                message: &line,
                content: None,
                hostname: None,
                app_name: None,
            },
            None,
        );
        assert_eq!(n.severity, Some(sev), "voss {word}");
        assert_eq!(
            n.attributes.get("extreme.slot").and_then(Value::as_str),
            Some("CP1")
        );
    }

    // MikroTik severity topics (warning, info, debug) + empty CEF event name + whitespace after topics
    for (topic, sev) in [
        ("system,warning", Some(4)),
        ("system,info", Some(6)),
        ("system,debug", Some(7)),
    ] {
        let line = format!("{topic} ether1 link down");
        let n = normalize(
            &SyslogParseInput {
                message: &line,
                content: None,
                hostname: None,
                app_name: None,
            },
            None,
        );
        assert_eq!(n.severity, sev, "mikrotik {topic}");
        assert!(n.is_network_event());
    }
    let mt_empty_cef = normalize(
        &SyslogParseInput {
            message: "CEF:0|MikroTik|RouterOS|7|1||5|msg=ether1 link down",
            content: None,
            hostname: None,
            app_name: None,
        },
        None,
    );
    assert_eq!(
        mt_empty_cef.parser_id,
        Some(SyslogParserId::MikroTikRouterOs)
    );
    let mt_double_space = normalize(
        &SyslogParseInput {
            message: "system,info  leading-space",
            content: None,
            hostname: None,
            app_name: None,
        },
        None,
    );
    assert!(mt_double_space.parser_id.is_none());

    // SNMP trap non-string varbind value types (Bool, Number, Array, Object, Null)
    let trap_label = snmp_trap_interface_label(
        &json!({
            "trapOid": "1.3.6.1.6.3.1.1.5.3",
            "varbinds": [
                { "oid": "1.3.6.1.2.1.2.2.1.2.1", "value": ["eth", 0, true, { "k": 1 }, null] }
            ]
        }),
        None,
    );
    assert!(!trap_label.is_empty());
}

#[test]
fn edge_cases_in_syslog_framing_structured_data_cef_and_vendors(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. RFC 5424 structured data escapes, unquoted values, and chained elements in message.rs
    let rfc5424 = parse_syslog_message(
        r#"<165>1 2026-10-13T10:11:09Z sw1 app 42 ID1 [meta k1="a\"b\\c\]" k2=bare][extra x="1"] hello"#,
    )
    .ok_or("expected parsed rfc5424")?;
    assert_eq!(rfc5424.header_format(), SyslogHeaderFormat::Rfc5424);
    assert_eq!(
        rfc5424
            .structured_data
            .get("meta")
            .and_then(|m| m.get("k1"))
            .map(String::as_str),
        Some(r#"a"b\c]"#)
    );
    assert_eq!(
        rfc5424
            .structured_data
            .get("meta")
            .and_then(|m| m.get("k2"))
            .map(String::as_str),
        Some("bare")
    );
    assert_eq!(
        rfc5424
            .structured_data
            .get("extra")
            .and_then(|m| m.get("x"))
            .map(String::as_str),
        Some("1")
    );

    // 2. RFC 3164 tag/colon/empty-pid edge cases in message.rs
    let tight_colon = parse_syslog_message("<134>Oct 13 10:11:09 core-sw1 sshd[]:auth failed");
    assert_eq!(
        tight_colon.as_ref().and_then(|m| m.app_name.as_deref()),
        Some("sshd")
    );
    assert_eq!(
        tight_colon.as_ref().and_then(|m| m.proc_id.as_deref()),
        None
    );

    let solo_tag = parse_syslog_message("<134>Oct 13 10:11:09 core-sw1 kernel:");
    assert_eq!(
        solo_tag.as_ref().and_then(|m| m.app_name.as_deref()),
        Some("kernel")
    );
    assert_eq!(solo_tag.as_ref().map(|m| m.message.as_str()), Some(""));

    let solo_word = parse_syslog_message("<134>Oct 13 10:11:09 core-sw1 rebooting");
    assert_eq!(solo_word.as_ref().and_then(|m| m.app_name.as_deref()), None);
    assert_eq!(
        solo_word.as_ref().map(|m| m.message.as_str()),
        Some("rebooting")
    );

    // 3. Structured data trailing space, unquoted bracket fallback, and lenient recovery
    let sd_ws = read_structured_data(r#"[auth@1 user="ada" ] ok"#);
    assert_eq!(sd_ws.params.len(), 1);
    let sd_lenient = read_structured_data(
        r#"[bad@1 ok="v\"1\\2" broken="it"s" garbage k2=x[y] unclosed="abc\] rest"#,
    );
    assert!(!sd_lenient.params.is_empty());
    let sd_empty_id = read_structured_data(r#"[ ] msg"#);
    assert!(sd_empty_id.params.is_empty());

    // 4. CEF escapes, 7-field no-extension form, out-of-range severities, and false-positive marker
    assert!(find_cef_start("CEF:xx|not|cef CEF:0|V|P|1|E|N|5|k=v").is_some());
    assert_eq!(unescape_header_field(r"a\|b\\c\x"), r"a|b\c\x");
    let cef_no_ext = parse_cef(r"CEF:0|Ven\|dor|Prod\\1|1.0|100|Event|8");
    assert!(cef_no_ext.is_some());
    assert_eq!(
        cef_no_ext.as_ref().map(|c| c.device_vendor.as_str()),
        Some("Ven|dor")
    );
    assert!(cef_no_ext.is_some_and(|c| c.extensions.is_empty()));
    let cef_ext = parse_cef(r"CEF:0|V|P|1|E|N|5|msg=a\=b\nc\rd\\e\|f");
    assert!(cef_ext.is_some());
    assert_eq!(cef_severity_to_syslog_severity("99"), None);
    assert_eq!(cef_severity_to_syslog_severity("unknown"), None);

    // 5. Vendor rule helper, compile invalid regex, has_key_value_pair boundary, and parser extract fallbacks
    let sample_rule = rule(NetworkEventType::InterfaceDown, &[], None, &[]);
    assert_eq!(sample_rule.event, NetworkEventType::InterfaceDown);
    assert!(compile("[unclosed").is_none());
    assert!(!has_key_value_pair("foobar=1", "bar"));
    assert!(has_key_value_pair("foobar=1 bar=2", "bar"));

    for id in [
        SyslogParserId::ExtremeExos,
        SyslogParserId::ExtremeVoss,
        SyslogParserId::ArubaAosCx,
        SyslogParserId::ArubaAosSwitch,
    ] {
        if let Some(p) = parser(id) {
            let empty_ctx = SyslogParseContext::new("unrelated plain text", None, None, None);
            let ex = (p.extract)(&empty_ctx);
            assert!(ex.fields.is_empty());
        }
    }
    Ok(())
}
