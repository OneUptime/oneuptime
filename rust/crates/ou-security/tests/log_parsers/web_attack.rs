//! The web attack parser's own suites (`WebAttack*.test.ts`, `WebSensitiveFileRequests.test.ts`,
//! `AccessLogFormat.test.ts`, `HaproxyLogFormat.test.ts`) - each line they read is in the
//! oracle corpus with Node's events - and what the corpus cannot hold: the readers' own answers,
//! and what `judgeSensitiveFileAnswers` decides of a scan's events, with what it remembers.

use chrono::{DateTime, Utc};
use ou_security::log_parsers::access_log_format::{
    get_access_log_format_error, read_access_log_format, AccessLogFormatProblem,
    MAX_ACCESS_LOG_FORMAT_LENGTH,
};
use ou_security::log_parsers::client_address_trust::{
    get_address_slot_text, read_client_address_evidence, resolve_client_address,
    span_address_attributes, ClientAddressReading,
};
use ou_security::log_parsers::haproxy::read_haproxy_log_line;
use ou_security::log_parsers::ocsf::OcsfSeverity;
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use ou_security::log_parsers::sensitive_file_answers::{
    judge_sensitive_file_answers, keep_sensitive_file_outcomes, read_sensitive_file_memory,
    write_sensitive_file_memory,
};
use ou_security::log_parsers::sensitive_file_probe::{
    read_body_size, read_content_type, read_sensitive_file_request, read_sensitive_path,
    SensitiveFileAnswer,
};
use ou_security::log_parsers::web_attack::{
    build_web_attack_message, log_address_attributes, parse, read_combined_log_trailing_fields,
    read_json_access_log, read_request_from_attributes, read_trailing_forwarded_for,
    read_web_attack_kind, severity_for_web_attack, WebAttackKind,
};
use ou_security::log_parsers::{
    matches_security_log_prefilter, parse_security_log_line, SECURITY_LOG_FORMAT_ATTRIBUTE,
};
use serde_json::{json, Map, Value};

use super::common::{line_of_spec, log_line, node_json, web_lines};

/// nginx's own `main` format, as its configuration writes it.
const NGINX_MAIN_FORMAT: &str = r#"log_format main '$remote_addr - $remote_user [$time_local] "$request" '
                '$status $body_bytes_sent "$http_referer" '
                '"$http_user_agent" "$http_x_forwarded_for"';"#;
/// ingress-nginx's `upstreaminfo` format.
const INGRESS_NGINX_FORMAT: &str = r#"log_format upstreaminfo '$remote_addr - $remote_user [$time_local] "$request" '
    '$status $body_bytes_sent "$http_referer" "$http_user_agent" '
    '$request_length $request_time [$proxy_upstream_name] [$proxy_alternative_upstream_name] $upstream_addr '
    '$upstream_response_length $upstream_response_time $upstream_status $req_id';"#;

#[test]
fn each_web_line_is_one_web_attack_and_passes_the_prefilter() {
    for line in [
        web_lines::SQL_INJECTION_ENCODED,
        web_lines::PATH_TRAVERSAL,
        web_lines::LOG4SHELL_IN_USER_AGENT,
        web_lines::JSON_ACCESS_LOG,
        web_lines::LOG4SHELL_IN_APPLICATION_LOG,
    ] {
        let events = parse_security_log_line(&log_line(line));

        assert_eq!(events.len(), 1, "{line}");
        assert_eq!(
            events[0]
                .attributes
                .get(SECURITY_LOG_FORMAT_ATTRIBUTE)
                .and_then(Value::as_str),
            Some("web-attack")
        );
        assert!(matches_security_log_prefilter(line), "{line}");
    }

    for line in [
        r#"203.0.113.40 - - [19/Oct/2026:10:00:00 +0000] "GET /index.html HTTP/1.1" 200 512 "-" "Mozilla/5.0""#,
        r#"{"remote_addr":"203.0.113.40","request":"GET /healthz HTTP/1.1","status":"200"}"#,
        "INFO order 1234 shipped",
    ] {
        assert!(parse(&log_line(line)).is_empty(), "{line}");
    }
}

#[test]
fn an_encoded_sql_injection_is_a_medium_http_activity_about_its_client() {
    let events = parse(&log_line(web_lines::SQL_INJECTION_ENCODED));
    let event = &events[0];

    assert_eq!(event.class_name, "HTTP Activity");
    assert_eq!(event.activity_name, "GET");
    assert_eq!(event.status_name, "Success");
    assert_eq!(event.severity_name, "Medium");
    assert_eq!(event.principal_ip, "203.0.113.40");
    assert_eq!(event.target_resource, "/item?id=1%27%20or%201%3D1");
    assert_eq!(
        event.message,
        "SQL injection attempt: GET /item?id=1%27%20or%201%3D1 → 200"
    );
    assert_eq!(event.request_outcome.as_deref(), Some("Reached App"));
}

#[test]
fn a_bare_jndi_string_names_the_attack_it_does_not_make() {
    assert_eq!(
        read_web_attack_kind("${jndi:ldap://x}"),
        Some(WebAttackKind::Log4Shell)
    );
    assert_eq!(
        read_web_attack_kind("%24%7Bjndi%3Aldap://x"),
        Some(WebAttackKind::Log4Shell)
    );
    assert_eq!(read_web_attack_kind("rule: '${jndi:'"), None);
    assert_eq!(read_web_attack_kind("LIKE '%${jndi:%'"), None);
    assert_eq!(
        read_web_attack_kind("x' OR 1=1"),
        Some(WebAttackKind::SqlInjection)
    );
    assert_eq!(
        read_web_attack_kind("/static/../../x"),
        Some(WebAttackKind::PathTraversal)
    );
}

#[test]
fn the_severity_follows_how_far_the_request_got() {
    assert_eq!(
        severity_for_web_attack(
            WebAttackKind::SqlInjection,
            Some(SecurityEventRequestOutcome::Rejected)
        ),
        OcsfSeverity::Low
    );
    assert_eq!(
        severity_for_web_attack(
            WebAttackKind::SqlInjection,
            Some(SecurityEventRequestOutcome::Errored)
        ),
        OcsfSeverity::High
    );
    assert_eq!(
        severity_for_web_attack(WebAttackKind::SqlInjection, None),
        OcsfSeverity::Medium
    );
    assert_eq!(
        severity_for_web_attack(
            WebAttackKind::Log4Shell,
            Some(SecurityEventRequestOutcome::Rejected)
        ),
        OcsfSeverity::High
    );
    assert_eq!(
        severity_for_web_attack(
            WebAttackKind::PathTraversal,
            Some(SecurityEventRequestOutcome::ReachedDatabase)
        ),
        OcsfSeverity::Critical
    );
}

#[test]
fn a_message_names_the_request_its_status_and_a_payload_the_target_does_not_hold() {
    assert_eq!(
        build_web_attack_message(
            WebAttackKind::Log4Shell,
            "get",
            "/",
            200,
            "${jndi:ldap://a/b}",
            false
        ),
        "Log4Shell exploit attempt: GET / → 200 · ${jndi:ldap://a/b}"
    );
    assert_eq!(
        build_web_attack_message(
            WebAttackKind::PathTraversal,
            "",
            "/a/../../b",
            0,
            "../../b",
            false
        ),
        "Path traversal attempt: /a/../../b"
    );
    assert_eq!(
        build_web_attack_message(WebAttackKind::SensitiveFile, "GET", "/.env", 200, "", true),
        "Sensitive file served: GET /.env → 200"
    );
}

#[test]
fn a_combined_lines_trailing_fields_and_its_forwarded_for() {
    assert_eq!(
        read_combined_log_trailing_fields(
            r#"10.0.0.5 - - [x] "GET / HTTP/1.1" 200 5 "-" "curl" "203.0.113.7""#
        ),
        Some(vec![
            "-".to_owned(),
            "curl".to_owned(),
            "203.0.113.7".to_owned()
        ])
    );
    assert_eq!(
        read_combined_log_trailing_fields(
            r#"10.0.0.5 - - [x] "GET / HTTP/1.1" 200 5 "-" "a \"b\"" 0.004"#
        ),
        None
    );
    assert_eq!(read_trailing_forwarded_for("-").as_deref(), Some(""));
    assert_eq!(
        read_trailing_forwarded_for("198.51.100.9, 203.0.113.7").as_deref(),
        Some("198.51.100.9, 203.0.113.7")
    );
    assert_eq!(read_trailing_forwarded_for("10.0.0.7:8080"), None);
    assert_eq!(read_trailing_forwarded_for("0.004"), None);
    assert_eq!(
        read_trailing_forwarded_for("[REDACTED]").as_deref(),
        Some("[REDACTED]")
    );
}

#[test]
fn a_sensitive_path_is_read_from_its_segments() {
    for (target, path) in [
        ("/.env", Some("/.env")),
        ("/app/.env.production", Some("/.env")),
        ("/.git/config", Some("/.git")),
        (
            "https://shop.example/wp-admin/install.php?x=1",
            Some("/wp-admin"),
        ),
        ("/%2Eenv", Some("/.env")),
        ("/server-status", Some("/server-status")),
        ("/a/server-status", None),
        ("/actuator/heapdump", Some("/actuator/env")),
        ("/environment", None),
        ("/", None),
    ] {
        assert_eq!(read_sensitive_path(target), path, "{target}");
    }

    assert_eq!(
        read_sensitive_file_request("/.env", 404, "", None).map(|r| r.answer),
        Some(SensitiveFileAnswer::Refused)
    );
    assert_eq!(
        read_sensitive_file_request("/.env", 200, "text/plain", Some(412.0)).map(|r| r.answer),
        Some(SensitiveFileAnswer::File)
    );
    assert_eq!(
        read_sensitive_file_request("/.env", 200, "text/html; charset=utf-8", Some(412.0))
            .map(|r| r.answer),
        Some(SensitiveFileAnswer::OwnPage)
    );
    assert_eq!(
        read_sensitive_file_request("/.env", 200, "", Some(0.0)).map(|r| r.answer),
        Some(SensitiveFileAnswer::Empty)
    );
    assert_eq!(
        read_sensitive_file_request("/.env", 200, "", None).map(|r| r.answer),
        Some(SensitiveFileAnswer::Unconfirmed)
    );
    assert_eq!(
        read_sensitive_file_request("/wp-admin", 200, "text/html", None),
        None
    );
    assert_eq!(
        read_content_type(r#"["text/plain; charset=utf-8"]"#),
        "text/plain"
    );
    assert_eq!(read_body_size("-"), Some(0.0));
    assert_eq!(read_body_size("12a"), None);
}

#[test]
fn haproxys_own_example_of_option_httplog() {
    let line = read_haproxy_log_line(
        r#"<134>Feb  6 12:14:14 localhost haproxy[14389]: 10.0.1.2:33317 [06/Feb/2009:12:14:14.655] http-in static/srv1 10/0/30/69/109 200 2750 - - ---- 1/1/1/1/0 0/0 {1wt.eu} {} "GET /index.html HTTP/1.1""#,
    );

    assert_eq!(line.as_ref().map(|l| l.client.as_str()), Some("10.0.1.2"));
    assert_eq!(
        line.as_ref().map(|l| l.route.frontend.as_str()),
        Some("http-in")
    );
    assert_eq!(
        line.as_ref().map(|l| l.route.backend.as_str()),
        Some("static")
    );
    assert_eq!(line.as_ref().map(|l| l.route.server.as_str()), Some("srv1"));
    assert_eq!(line.as_ref().map(|l| l.status), Some(200));
    assert_eq!(line.as_ref().map(|l| l.method.as_str()), Some("GET"));
    assert_eq!(
        line.as_ref().map(|l| l.target.as_str()),
        Some("/index.html")
    );
}

#[test]
fn what_an_access_log_format_refuses_and_why() {
    assert_eq!(
        read_access_log_format(&format!(
            "$remote_addr {}",
            "x".repeat(MAX_ACCESS_LOG_FORMAT_LENGTH)
        )),
        Err(AccessLogFormatProblem::TooLong {
            max: MAX_ACCESS_LOG_FORMAT_LENGTH
        })
    );
    assert_eq!(
        read_access_log_format(r#"log_format main '$remote_addr - "$request""#),
        Err(AccessLogFormatProblem::NotClosed)
    );
    assert_eq!(
        read_access_log_format("combined"),
        Err(AccessLogFormatProblem::NoField)
    );
    assert_eq!(
        read_access_log_format(r#""$request" $status "$http_x_forwarded_for""#),
        Err(AccessLogFormatProblem::NoConnectionAddress)
    );
    assert_eq!(
        read_access_log_format(
            r#"$remote_addr "$request" $http_user_agent $http_x_forwarded_for $http_referer"#
        ),
        Err(AccessLogFormatProblem::UnclearField {
            variable: "http_x_forwarded_for".to_owned()
        })
    );
    assert_eq!(
        read_access_log_format(r#"$remote_user $remote_addr $http_x_forwarded_for "$request""#),
        Err(AccessLogFormatProblem::UnclearField {
            variable: "remote_addr".to_owned()
        })
    );

    for text in [
        r#"log-format "%ci:%cp [%tr] %ft %b/%s %TR/%Tw/%Tc/%Tr/%Ta %ST %B %CC %CS %tsc %ac/%fc/%bc/%sc/%rc %sq/%bq %hr %hs %{+Q}r""#,
        "%ci:%cp [%tr] %ft %b/%s %TR/%Tw/%Tc/%Tr/%Ta %ST %B %CC %CS %tsc %ac/%fc/%bc/%sc/%rc %sq/%bq %hr %hs %{+Q}r",
        "option httplog",
        "  option httpslog",
        r#"log-format "%[src]:%[src_port] %[capture.req.hdr(0)] %{+Q}r""#,
        r#"log-format "%ci:%cp %ST %{+Q}r"#,
    ] {
        assert_eq!(read_access_log_format(text), Err(AccessLogFormatProblem::HaproxyFormat), "{text}");
    }

    for known in [NGINX_MAIN_FORMAT, INGRESS_NGINX_FORMAT] {
        assert!(
            matches!(read_access_log_format(known), Ok(Some(_))),
            "{known}"
        );
        assert_eq!(get_access_log_format_error(known), None);
    }

    assert!(matches!(
        read_access_log_format(r#"$remote_addr "$request" %ST "$http_user_agent""#),
        Ok(Some(_))
    ));
    assert_eq!(
        read_access_log_format("log-format-upstream: combined"),
        Err(AccessLogFormatProblem::NoField)
    );
    assert_eq!(
        read_access_log_format(r#"LogFormat "%h %l %u %t \"%r\" %>s %b" common"#),
        Err(AccessLogFormatProblem::NoField)
    );

    assert_eq!(get_access_log_format_error(""), None);
    assert_eq!(
        get_access_log_format_error("option httplog").as_deref(),
        Some("This is an HAProxy log format. OneUptime reads HAProxy's httplog and httpslog lines as they are, so leave this empty.")
    );
    assert_eq!(
        get_access_log_format_error("combined").as_deref(),
        Some("This is no nginx log format: it names no field, such as $remote_addr.")
    );
    assert_eq!(
        get_access_log_format_error(r#""$request" "$http_x_forwarded_for""#).as_deref(),
        Some("Your log format must log the address that connected, $remote_addr, so OneUptime can tell whether it was a proxy you trust.")
    );
    assert_eq!(
        get_access_log_format_error(r#"$remote_addr "$request" $http_user_agent $http_x_forwarded_for $http_referer"#).as_deref(),
        Some("OneUptime can't tell where $http_x_forwarded_for ends in your log format. Put it in quotes, as \"$http_x_forwarded_for\".")
    );
    assert_eq!(
        get_access_log_format_error("log_format main '$remote_addr").as_deref(),
        Some("A quote in your log format never closes. Paste it as your nginx.conf writes it.")
    );
}

/// `fixtures/log_parsers/sensitive_file_answers.jsonl`: scans of a site's requests for sensitive
/// files, with what Node's judgeSensitiveFileAnswers kept of each and the memory it wrote.
#[test]
fn what_a_scan_decides_of_a_sites_answers_and_remembers_is_nodes() {
    let mut checked = 0;

    for raw in include_str!("../fixtures/log_parsers/sensitive_file_answers.jsonl").lines() {
        let Ok(case) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let name = case.get("name").and_then(Value::as_str).unwrap_or("?");
        let now = case
            .get("now")
            .and_then(Value::as_str)
            .and_then(|now| DateTime::parse_from_rfc3339(now).ok())
            .map(|now| now.with_timezone(&Utc).timestamp_millis())
            .unwrap_or(0);
        let mut memory =
            read_sensitive_file_memory(case.get("memory").filter(|m| !m.is_null()), now);
        let events: Vec<_> = case
            .get("lines")
            .and_then(Value::as_array)
            .map(|lines| {
                lines
                    .iter()
                    .flat_map(|spec| parse(&line_of_spec(spec)))
                    .collect()
            })
            .unwrap_or_default();
        let judged = if case.get("keep").and_then(Value::as_bool) == Some(true) {
            let mut events = events;

            for event in &mut events {
                event.request_outcome = Some("Reached App".to_owned());
            }

            keep_sensitive_file_outcomes(&mut events);
            events
        } else {
            judge_sensitive_file_answers(events, Some(&mut memory))
        };

        assert_eq!(
            Value::Array(judged.iter().map(node_json).collect()),
            case.get("judged").cloned().unwrap_or(Value::Null),
            "{name}"
        );
        assert_eq!(
            write_sensitive_file_memory(&memory),
            case.get("memoryOut").cloned().unwrap_or(Value::Null),
            "{name}"
        );
        assert_eq!(
            Some(memory.is_changed),
            case.get("isChanged").and_then(Value::as_bool),
            "{name}"
        );
        checked += 1;
    }

    assert!(checked >= 14);
}

/// Whether a reader takes this address from a request that holds it under one name alone.
fn names_the_client(reading: &ClientAddressReading, address: &str) -> bool {
    let claimed = reading.claimed.as_ref().map(get_address_slot_text);
    reading.address == address || claimed.as_deref() == Some(address)
}

/// What looks for the requests of an address looks under exactly the names a reader takes an
/// event's address from: a name a reader learns has to be in the list, and the other way round.
#[test]
fn an_address_is_looked_for_under_each_name_a_reader_takes_it_from() {
    const ADDRESS: &str = "198.51.100.7";
    const NO_CLIENT: [&str; 10] = [
        "destination.address",
        "enduser.id",
        "host.ip",
        "http.host",
        "http.request.header.via",
        "net.host.ip",
        "server.address",
        "server.socket.address",
        "url.path",
        "user_agent.original",
    ];
    let as_recorded = |name: &str| -> [Map<String, Value>; 2] {
        [ADDRESS.to_owned(), format!("for={ADDRESS}")]
            .map(|value| Map::from_iter([(name.to_owned(), Value::String(value))]))
    };
    let of_a_span = |name: &str| {
        as_recorded(name).iter().any(|attributes| {
            let evidence = read_client_address_evidence(attributes, &[]);
            names_the_client(&resolve_client_address(&evidence, None), ADDRESS)
        })
    };
    let of_a_log_line = |name: &str| {
        as_recorded(name).into_iter().any(|mut fields| {
            let request = read_request_from_attributes(&fields, None);
            let is_recorded = request
                .client_reading
                .is_some_and(|reading| names_the_client(&reading, ADDRESS));
            fields.insert("url".to_owned(), json!("/"));
            let line = read_json_access_log(&Value::Object(fields).to_string());
            is_recorded
                || line.is_some_and(|line| {
                    let headers = [line.forwarded_for, line.forwarded];
                    line.client_ip == ADDRESS
                        || headers.iter().flatten().any(|hops| hops.contains(ADDRESS))
                })
        })
    };

    let (span, log) = (span_address_attributes(), log_address_attributes());
    for name in log.all().into_iter().chain(NO_CLIENT) {
        assert_eq!(
            span.all().contains(&name),
            of_a_span(name),
            "a span's {name}"
        );
        assert_eq!(
            log.all().contains(&name),
            of_a_log_line(name),
            "a log line's {name}"
        );
    }
    for name in span.all() {
        assert!(log.all().contains(&name), "a log line holds {name} too");
    }
}
