//! Behavioral coverage for `request_outcome`, `scrubbed`, and `windows_record` transport shapes.

use std::collections::HashMap;

use ou_security::log_parsers::client_address_trust::{
    ClientAddressTrust, CLIENT_ADDRESS_TRUST_ATTRIBUTE,
};
use ou_security::log_parsers::json::{parse as parse_js, JsValue};
use ou_security::log_parsers::request_outcome::{
    apply_request_assessment, assess_request_trace, did_request_wait_as_asked,
    find_database_evidence, find_server_span, read_requested_delay_seconds,
    read_status_code_number, request_span_attributes_read, RequestTraceException, RequestTraceSpan,
    SecurityEventRequestOutcome, SPAN_STATUS_ERROR,
};
use ou_security::log_parsers::scrubbed::{
    clear_address_scrubbed, clear_event_user_scrubbed, erased_user_attribute, find_all_hash_tokens,
    find_hash_token, get_signal_of_scrubbed_address_place, hashed_user_attribute,
    hashed_user_source_attributes, is_address_vault_token, is_current_scrub_hash_token,
    is_event_user_erased, locate_hashed_user_field, mark_address_scrubbed,
    mark_event_user_scrubbed, name_address_scrub_rule, name_hashed_event_user, read_event_user,
    read_event_users, read_hashed_event_user, read_hidden_event_user, read_scrubbed_address,
    read_scrubbed_value, ScrubPlaceholderKind, ScrubbedAddress, ScrubbedAddressKind,
    ScrubbedAddressPlace, ScrubbedAddressRole, ScrubbedAddressSignal, ScrubbedUser,
    ScrubbedUserRole, HASHED_USER_BODY_FIELD, REQUEST_USER_ATTRIBUTE, USER_ERASED_ON_REQUEST,
};
use ou_security::log_parsers::web_attack::{
    request_attributes, WebAttackKind, WEB_ATTACK_KIND_ATTRIBUTE, WEB_ATTACK_PAYLOAD_ATTRIBUTE,
};
use ou_security::log_parsers::windows_record::{read_otlp_any_value, read_windows_event_record};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{Map, Value};

fn span(
    span_id: &str,
    parent_span_id: &str,
    kind: &str,
    status_code: i32,
    duration_ms: f64,
    attrs: &[(&str, &str)],
) -> RequestTraceSpan {
    let mut attributes = HashMap::new();
    for &(k, v) in attrs {
        attributes.insert(k.to_owned(), v.to_owned());
    }
    RequestTraceSpan {
        span_id: span_id.to_owned(),
        parent_span_id: parent_span_id.to_owned(),
        name: "op".to_owned(),
        kind: kind.to_owned(),
        status_code,
        duration_ms,
        attributes,
    }
}

#[test]
fn request_outcome_delay_span_lookup_database_evidence_and_trace_application() {
    assert_eq!(read_status_code_number(200.0), 200);
    assert_eq!(read_status_code_number(f64::NAN), 0);
    let keys = request_span_attributes_read();
    assert!(keys.contains(&"http.response.status_code"));
    assert!(keys.contains(&"db.query.text"));

    // decode_request_text + read_requested_delay_seconds (sleep, pg_sleep, WAITFOR DELAY, invalid hex)
    assert_eq!(read_requested_delay_seconds("id=1%20AND%20SLEEP(5)"), 5.0);
    assert_eq!(read_requested_delay_seconds("id=1+AND+pg_sleep(7.5)"), 7.5);
    assert_eq!(
        read_requested_delay_seconds("'; WAITFOR DELAY '0:0:12'--"),
        12.0
    );
    assert_eq!(read_requested_delay_seconds("sleep(1)"), 0.0);
    assert_eq!(read_requested_delay_seconds("sleep(999)"), 0.0);
    assert_eq!(read_requested_delay_seconds("sleep(abc)"), 0.0);
    assert_eq!(read_requested_delay_seconds("%zz%2"), 0.0);
    assert_eq!(read_requested_delay_seconds("%ff%fe"), 0.0);
    assert!(did_request_wait_as_asked(5.0, 5200.0));
    assert!(!did_request_wait_as_asked(0.0, 5000.0));
    assert!(!did_request_wait_as_asked(5.0, f64::NAN));
    assert!(!did_request_wait_as_asked(5.0, 100.0));

    // find_server_span: cycle guard, outermost server, fallback to non-server with status_code
    let cyclic = vec![
        span("a", "b", "INTERNAL", 0, 10.0, &[]),
        span(
            "b",
            "a",
            "INTERNAL",
            0,
            10.0,
            &[("http.status_code", "200")],
        ),
    ];
    let found = find_server_span(&cyclic, "a");
    assert_eq!(found.map(|s| s.span_id.as_str()), Some("b"));

    let nested_servers = vec![
        span("child", "parent", "SPAN_KIND_SERVER", 0, 10.0, &[]),
        span("parent", "ext", "SPAN_KIND_SERVER", 0, 20.0, &[]),
    ];
    assert_eq!(
        find_server_span(&nested_servers, "unknown").map(|s| s.span_id.as_str()),
        Some("parent")
    );
    let server_cycle = vec![
        span("s1", "s2", "SERVER", 0, 10.0, &[]),
        span("s2", "s1", "SERVER", 0, 10.0, &[]),
    ];
    assert_eq!(
        find_server_span(&server_cycle, "").map(|s| s.span_id.as_str()),
        Some("s1")
    );

    // find_database_evidence: empty markers, long statement truncation with ellipsis
    let long_sql = format!("SELECT {} FROM users WHERE sleep(5)", "x".repeat(600));
    let db_spans = vec![span(
        "db1",
        "srv",
        "CLIENT",
        0,
        5100.0,
        &[
            ("db.system.name", "postgresql"),
            ("db.query.text", &long_sql),
        ],
    )];
    assert!(find_database_evidence(&db_spans, &[]).is_none());
    let db_ev = find_database_evidence(&db_spans, &["sleep(5)".to_owned()]);
    assert!(db_ev.is_some());
    if let Some(ev) = db_ev {
        assert_eq!(ev.system, "postgresql");
        assert!(ev.statement.ends_with('…'));
    }

    // assess_request_trace + apply_request_trace_assessment with scrubbed vault token,
    // claimed client address, hashed user, exception, DB evidence, delay, and web attack rejudge.
    let token = "[HASHED:0123456789abcdef]";
    let user_tok = "[HASHED:fedcba9876543210]";
    let trace_spans = vec![
        span(
            "srv",
            "",
            "SPAN_KIND_SERVER",
            SPAN_STATUS_ERROR,
            5200.0,
            &[
                ("http.response.status_code", "200"),
                ("http.request.method", "GET"),
                ("url.path", "/items"),
                ("url.query", "id=1+AND+sleep(5)"),
                ("http.route", "/items"),
                ("client.address", token),
                ("http.request.header.x-forwarded-for", "198.51.100.99"),
                ("user_agent.original", "sqlmap/1.7"),
                ("enduser.id", user_tok),
            ],
        ),
        span(
            "db",
            "srv",
            "CLIENT",
            0,
            5100.0,
            &[
                ("db.system", "mysql"),
                (
                    "db.statement",
                    "SELECT * FROM items WHERE id=1 AND sleep(5)",
                ),
            ],
        ),
    ];
    let exc = RequestTraceException {
        span_id: "srv".to_owned(),
        fingerprint: "fp-1".to_owned(),
        exception_type: "SqlError".to_owned(),
        message: "syntax error".to_owned(),
    };
    let assessment = assess_request_trace(
        &trace_spans,
        &[exc],
        "srv",
        &["sleep(5)".to_owned()],
        "",
        None,
    );
    assert_eq!(
        assessment.outcome,
        Some(SecurityEventRequestOutcome::ReachedDatabase)
    );
    assert_eq!(assessment.requested_delay_seconds, 5.0);

    let mut event = NormalizedEvent::default();
    // Seed a non-vault redacted marker so vault token upgrades it
    mark_address_scrubbed(
        &mut event.attributes,
        ScrubbedAddressRole::Principal,
        &ScrubbedAddress {
            kind: ScrubbedAddressKind::Redacted,
            value: "[REDACTED]".to_owned(),
        },
        ScrubbedAddressPlace::LogBody,
    );
    event.attributes.insert(
        WEB_ATTACK_KIND_ATTRIBUTE.to_owned(),
        Value::String(WebAttackKind::SqlInjection.as_str().to_owned()),
    );
    event.attributes.insert(
        WEB_ATTACK_PAYLOAD_ATTRIBUTE.to_owned(),
        Value::String("sleep(5)".to_owned()),
    );
    apply_request_assessment(&mut event, &assessment);
    assert_eq!(event.principal_user, user_tok);
    assert_eq!(event.activity_name, "GET");
    assert_eq!(event.status_name, "Success");
    assert_eq!(event.request_outcome.as_deref(), Some("Reached Database"));
    assert!(event
        .attributes
        .contains_key(request_attributes::EXCEPTION_FINGERPRINT));
    assert!(event
        .attributes
        .contains_key(request_attributes::DATABASE_DURATION_MS));
    assert!(event
        .attributes
        .contains_key(request_attributes::REQUESTED_DELAY_SECONDS));

    // Claimed-only trust path when no verified IP and no scrubbed address
    let claimed_spans = vec![span(
        "srv2",
        "",
        "SPAN_KIND_SERVER",
        0,
        15.0,
        &[
            ("http.response.status_code", "403"),
            ("http.request.header.x-forwarded-for", "203.0.113.7"),
            ("enduser.id", "alice"),
        ],
    )];
    let claimed_assess = assess_request_trace(&claimed_spans, &[], "srv2", &[], "", None);
    let mut ev2 = NormalizedEvent::default();
    apply_request_assessment(&mut ev2, &claimed_assess);
    assert_eq!(
        ev2.attributes
            .get(CLIENT_ADDRESS_TRUST_ATTRIBUTE)
            .and_then(Value::as_str),
        Some(ClientAddressTrust::Claimed.as_str())
    );
    assert_eq!(ev2.principal_user, "alice");
    assert_eq!(ev2.status_name, "Failure");
}

#[test]
fn scrubbed_addresses_users_tokens_rules_and_vault_naming() {
    assert_eq!(ScrubbedAddressKind::Redacted.as_str(), "redacted");
    assert_eq!(ScrubbedAddressKind::Masked.as_str(), "masked");
    assert_eq!(ScrubbedAddressKind::Hashed.as_str(), "hashed");
    assert_eq!(ScrubbedAddressPlace::LogBody.as_str(), "log-body");
    assert_eq!(
        ScrubbedAddressPlace::LogAttributes.as_str(),
        "log-attributes"
    );
    assert_eq!(
        ScrubbedAddressPlace::SpanAttributes.as_str(),
        "span-attributes"
    );
    assert_eq!(ScrubbedAddressSignal::Log.as_str(), "log");
    assert_eq!(ScrubbedAddressSignal::Trace.as_str(), "trace");
    assert_eq!(
        get_signal_of_scrubbed_address_place(ScrubbedAddressPlace::SpanAttributes),
        ScrubbedAddressSignal::Trace
    );
    assert_eq!(
        get_signal_of_scrubbed_address_place(ScrubbedAddressPlace::LogBody),
        ScrubbedAddressSignal::Log
    );

    let tok1 = "[HASHED:0123456789abcdef]";
    let tok2 = "[HASHED:fedcba9876543210]";
    assert!(is_current_scrub_hash_token(tok1));
    assert!(!is_current_scrub_hash_token("[HASHED:8c87b489]"));
    assert!(is_address_vault_token(ScrubbedAddressKind::Hashed, tok1));
    assert!(!is_address_vault_token(ScrubbedAddressKind::Redacted, tok1));
    assert_eq!(
        find_hash_token(&format!("prefix [HASHED:bad] {tok1} suffix")),
        Some(tok1)
    );
    assert_eq!(
        find_all_hash_tokens(&format!("{tok1} [HASHED:short] {tok2}")),
        vec![tok1.to_owned(), tok2.to_owned()]
    );
    assert!(read_scrubbed_value(&"a".repeat(200)).is_none());
    assert!(read_scrubbed_address(&"a".repeat(200)).is_none());

    // name_address_scrub_rule: empty id no-op, empty name removes, >255 truncates, clear removes all
    let mut attrs = Map::new();
    name_address_scrub_rule(&mut attrs, ScrubbedAddressRole::Principal, "", "ignored");
    assert!(attrs.is_empty());
    let long_name = "R".repeat(300);
    name_address_scrub_rule(
        &mut attrs,
        ScrubbedAddressRole::Target,
        "rule-1",
        &long_name,
    );
    assert!(attrs.get("oneuptime.target_address_scrub_rule").is_some());
    name_address_scrub_rule(&mut attrs, ScrubbedAddressRole::Target, "rule-1", "   ");
    assert!(attrs.get("oneuptime.target_address_scrub_rule").is_none());
    clear_address_scrubbed(&mut attrs, ScrubbedAddressRole::Target);
    assert!(attrs.is_empty());

    // User scrubbing, vault naming, erased flag, and field location
    assert_eq!(
        hashed_user_attribute(ScrubbedUserRole::Target),
        "oneuptime.target_user_hashed_as"
    );
    assert_eq!(
        hashed_user_source_attributes(ScrubbedUserRole::Target),
        (
            "oneuptime.target_user_hashed_in",
            "oneuptime.target_user_hashed_field"
        )
    );
    assert_eq!(
        erased_user_attribute(ScrubbedUserRole::Principal),
        "oneuptime.principal_user_erased"
    );
    assert_eq!(
        erased_user_attribute(ScrubbedUserRole::Target),
        "oneuptime.target_user_erased"
    );

    let (pu, tu) = read_event_users(
        tok1,
        "[REDACTED]",
        &mut attrs,
        Some("log"),
        "attributes.user",
        "attributes.target",
    );
    assert_eq!(pu, tok1);
    assert!(tu.is_empty());
    let hidden_p = read_hidden_event_user(&attrs, ScrubbedUserRole::Principal);
    assert!(hidden_p.is_some());
    assert_eq!(
        hidden_p.as_ref().and_then(|h| h.signal.as_deref()),
        Some("log")
    );
    let hidden_t = read_hidden_event_user(&attrs, ScrubbedUserRole::Target);
    assert_eq!(
        hidden_t.as_ref().map(|h| h.kind),
        Some(ScrubPlaceholderKind::Redacted)
    );

    // name_hashed_event_user for Principal (updates enduser.id, observables, keeps hashed_as + source)
    let mut ev = NormalizedEvent {
        principal_user: tok1.to_owned(),
        observables: vec![tok1.to_owned(), "198.51.100.1".to_owned()],
        attributes: attrs.clone(),
        ..NormalizedEvent::default()
    };
    ev.attributes.insert(
        REQUEST_USER_ATTRIBUTE.to_owned(),
        Value::String(tok1.to_owned()),
    );
    name_hashed_event_user(&mut ev, ScrubbedUserRole::Principal, tok1, "  ");
    assert_eq!(ev.principal_user, tok1);
    name_hashed_event_user(
        &mut ev,
        ScrubbedUserRole::Principal,
        tok1,
        "alice@corp.example",
    );
    assert_eq!(ev.principal_user, "alice@corp.example");
    assert_eq!(
        ev.attributes
            .get(REQUEST_USER_ATTRIBUTE)
            .and_then(Value::as_str),
        Some("alice@corp.example")
    );
    assert_eq!(
        read_hashed_event_user(&ev.attributes, ScrubbedUserRole::Principal),
        tok1
    );
    assert!(ev.observables.contains(&"alice@corp.example".to_owned()));
    assert!(!ev.observables.contains(&tok1.to_owned()));

    // Target role naming without valid signal removes source_in/source_field
    mark_event_user_scrubbed(
        &mut ev.attributes,
        ScrubbedUserRole::Target,
        &ScrubbedUser {
            kind: ScrubPlaceholderKind::Hashed,
            value: tok2.to_owned(),
        },
        None,
        "",
    );
    name_hashed_event_user(&mut ev, ScrubbedUserRole::Target, tok2, "bob@corp.example");
    assert_eq!(ev.target_user, "bob@corp.example");
    ev.attributes.insert(
        erased_user_attribute(ScrubbedUserRole::Target).to_owned(),
        Value::String(USER_ERASED_ON_REQUEST.to_owned()),
    );
    assert!(is_event_user_erased(
        &ev.attributes,
        ScrubbedUserRole::Target
    ));
    clear_event_user_scrubbed(&mut ev.attributes, ScrubbedUserRole::Target);

    // locate_hashed_user_field: exact attr, body, substring attr, missing
    let mut loc_attrs = Map::new();
    loc_attrs.insert("user.name".to_owned(), Value::String(tok1.to_owned()));
    loc_attrs.insert(
        "note".to_owned(),
        Value::String(format!("actor={tok2} acted")),
    );
    assert_eq!(
        locate_hashed_user_field(tok1, &loc_attrs, None, &["user.name"]),
        "attributes.user.name"
    );
    assert_eq!(
        locate_hashed_user_field(tok2, &loc_attrs, Some(&format!("logged {tok2}")), &[]),
        HASHED_USER_BODY_FIELD
    );
    assert_eq!(
        locate_hashed_user_field(tok2, &loc_attrs, None, &[]),
        "attributes.note"
    );
    assert_eq!(locate_hashed_user_field("plain", &loc_attrs, None, &[]), "");
    assert_eq!(read_event_user("alice").user, "alice");
}

/// Compared one by one, the names of these would take longer than a test may.
#[test]
fn a_hashed_user_is_found_among_many_attributes() {
    let token = "[HASHED:0123456789abcdef]";
    let attribute = |n: usize| (format!("key-{n}"), Value::String("a".to_owned()));
    let mut attributes: Map<String, Value> = (0..300_000).map(attribute).collect();
    attributes.insert("user.name".to_owned(), Value::String(token.to_owned()));
    let field = locate_hashed_user_field(token, &attributes, None, &["enduser.id"]);
    assert_eq!(field, "attributes.user.name");
}

#[test]
fn windows_record_otlp_collector_winlogbeat_shipper_and_xml_shapes() {
    // OTLP AnyValue unwrapping: scalar wrappers, kvlistValue (with __proto__ skipped), arrayValue, depth guard
    let otlp_json = serde_json::json!({
        "kvlistValue": {
            "values": [
                { "key": "event_id", "value": { "kvlist_value": { "values": [
                    { "key": "id", "value": { "intValue": 4688 } }
                ]}}},
                { "key": "provider", "value": { "kvlistValue": { "values": [
                    { "key": "name", "value": { "stringValue": "Microsoft-Windows-Security-Auditing" } }
                ]}}},
                { "key": "__proto__", "value": { "stringValue": "blocked" } },
                { "key": "channel", "value": { "string_value": "Security" } },
                { "key": "computer", "value": { "stringValue": "OTLP-HOST" } },
                { "key": "record_id", "value": { "int_value": 101 } },
                { "key": "system_time", "value": { "stringValue": "2026-02-01T12:00:00Z" } },
                { "key": "keywords", "value": { "arrayValue": { "values": [
                    { "stringValue": "Audit Success" },
                    { "boolValue": true },
                    { "doubleValue": 1.5 }
                ]}}},
                { "key": "security", "value": { "kvlistValue": { "values": [
                    { "key": "user_id", "value": { "stringValue": "S-1-5-18" } }
                ]}}},
                { "key": "event_data", "value": { "kvlistValue": { "values": [
                    { "key": "data", "value": { "array_value": { "values": [
                        { "kvlistValue": { "values": [{ "key": "NewProcessName", "value": { "stringValue": "C:\\cmd.exe" } }] } },
                        { "kvlistValue": { "values": [{ "key": "", "value": { "stringValue": "anon1" } }] } },
                        { "stringValue": "anon2" }
                    ]}}},
                    { "key": "CommandLine", "value": { "stringValue": "cmd /c whoami" } }
                ]}}},
                { "key": "user_data", "value": { "kvlistValue": { "values": [
                    { "key": "data", "value": { "kvlistValue": { "values": [
                        { "key": "Extra", "value": { "stringValue": "ud-val" } }
                    ]}}}
                ]}}}
            ]
        }
    });
    let rec = read_windows_event_record(&otlp_json.to_string());
    assert!(rec.is_some());
    if let Some(r) = rec {
        assert_eq!(r.event_id, 4688);
        assert_eq!(r.computer, "OTLP-HOST");
        assert_eq!(r.user_sid, "S-1-5-18");
        assert_eq!(
            r.data.get("NewProcessName").map(String::as_str),
            Some(r"C:\cmd.exe")
        );
        assert_eq!(r.data.get("param1").map(String::as_str), Some("anon1"));
        assert_eq!(r.data.get("param2").map(String::as_str), Some("anon2"));
        assert_eq!(r.data.get("Extra").map(String::as_str), Some("ud-val"));
        assert!(!r.data.contains_key("__proto__"));
    }

    // Depth limit and invalid wrapper
    assert_eq!(read_otlp_any_value(None, 0), JsValue::Null);
    if let Some(v) = parse_js(r#"{"unknown":1}"#) {
        assert_eq!(read_otlp_any_value(Some(&v), 0), JsValue::Null);
        assert_eq!(read_otlp_any_value(Some(&v), 99), JsValue::Null);
    }

    // Shipper JSON with nested Provider.Name, nested UserData, StringInserts beyond known names
    let shipper = serde_json::json!({
        "EventID": 4698,
        "Provider": { "Name": "Microsoft-Windows-Security-Auditing" },
        "ComputerName": "SHIP-1",
        "RecordNumber": 55,
        "TimeCreated": "2026-02-01T12:00:00Z",
        "UserData": {
            "Inner": { "CustomA": "v1" },
            "FlatB": "v2"
        },
        "StringInserts": [
            "S-1", "alice", "CORP", "0x1", "\\Task", "<Task/>",
            "k1", "p1", "pp1", "l1", "fqdn1", "extra12"
        ]
    });
    let srec = read_windows_event_record(&shipper.to_string());
    assert!(srec.is_some());
    if let Some(r) = srec {
        assert_eq!(r.data.get("CustomA").map(String::as_str), Some("v1"));
        assert_eq!(r.data.get("FlatB").map(String::as_str), Some("v2"));
        assert_eq!(r.data.get("param12").map(String::as_str), Some("extra12"));
    }

    // Winlogbeat ECS shape
    let wlb = serde_json::json!({
        "@timestamp": "2026-02-01T12:00:00Z",
        "host": { "name": "WIN-ECS" },
        "winlog": {
            "event_id": 4625,
            "provider_name": "Microsoft-Windows-Security-Auditing",
            "channel": "Security",
            "record_id": 88,
            "computer_name": "WIN-ECS",
            "user": { "identifier": "S-1-5-21-1" },
            "event_data": { "TargetUserName": "bob", "Status": "0xc000006d" },
            "user_data": { "Detail": "x" }
        }
    });
    let wrec = read_windows_event_record(&wlb.to_string());
    assert!(wrec.is_some());
    if let Some(r) = wrec {
        assert_eq!(r.event_id, 4625);
        assert_eq!(
            r.data.get("TargetUserName").map(String::as_str),
            Some("bob")
        );
    }

    // Invalid XML / non-event inputs
    assert!(read_windows_event_record("").is_none());
    assert!(read_windows_event_record("not json or xml").is_none());
    assert!(read_windows_event_record("<Event><System></System></Event>").is_none());
}
