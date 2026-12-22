//! `SecurityLogParser.test.ts`: the dispatcher reads each line as the format it is, the
//! prefilter lets every line a parser reads through, and a long line takes time in line
//! with it.

use std::time::Instant;

use ou_security::log_parsers::log_line::{
    SECURITY_LOG_RESOURCE_ID_ATTRIBUTE, SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE,
};
use ou_security::log_parsers::{
    matches_security_log_prefilter, parse_security_log_line, ported_security_log_formats,
    security_log_prefilter, SecurityLogFormat, SecurityLogLine, SECURITY_LOG_FORMATS,
    SECURITY_LOG_FORMAT_ATTRIBUTE,
};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{json, Value};

use super::common::{
    generated_texts, log_line, log_line_attrs, ssh_lines, sudo_lines, SeededRandom,
    NOT_SSH_SIGN_INS, NOT_SUDO_LINES,
};
use super::kubernetes_audit::audit_event;
use super::security_device::device_lines;

fn parse(body: &str) -> Vec<NormalizedEvent> {
    parse_security_log_line(&log_line_attrs(body, json!({ "host.name": "web-03" })))
}

fn format_of(event: &NormalizedEvent) -> &str {
    event
        .attributes
        .get(SECURITY_LOG_FORMAT_ATTRIBUTE)
        .and_then(Value::as_str)
        .unwrap_or("")
}

// Every line a ported parser turns into events, by the format it turns into.
fn event_lines() -> Vec<(SecurityLogFormat, String)> {
    let mut lines: Vec<(SecurityLogFormat, String)> = Vec::new();

    lines.extend(
        ssh_lines::ALL
            .iter()
            .map(|line| (SecurityLogFormat::SshSignIn, (*line).to_owned())),
    );
    lines.extend(
        sudo_lines::ALL
            .iter()
            .map(|line| (SecurityLogFormat::Sudo, (*line).to_owned())),
    );

    for line in [
        device_lines::PALO_ALTO_THREAT,
        device_lines::PALO_ALTO_DENY,
        device_lines::FORTI_GATE_ADMIN_LOGIN_FAILED,
        device_lines::MIKRO_TIK_LOGIN_FAILURE,
    ] {
        lines.push((SecurityLogFormat::Cef, line.to_owned()));
    }

    for line in [
        device_lines::ZSCALER_LEEF_BLOCKED,
        device_lines::QRADAR_LEEF2,
    ] {
        lines.push((SecurityLogFormat::Leef, line.to_owned()));
    }

    for record in kubernetes_lines() {
        lines.push((SecurityLogFormat::KubernetesAudit, record));
    }

    lines
}

// AUDIT_EXEC, AUDIT_PRIVILEGED_POD, AUDIT_CLUSTER_ADMIN and AUDIT_FORBIDDEN.
fn kubernetes_lines() -> Vec<String> {
    vec![
        audit_event(json!({
            "verb": "create",
            "objectRef": { "resource": "pods", "namespace": "default", "name": "web-7d9", "subresource": "exec" },
        }))
        .to_string(),
        audit_event(json!({
            "verb": "create",
            "user": { "username": "system:serviceaccount:kube-system:daemon-set-controller" },
            "objectRef": { "resource": "pods", "namespace": "monitoring" },
            "requestObject": { "spec": { "containers": [{ "securityContext": { "privileged": true } }] } },
        }))
        .to_string(),
        audit_event(json!({
            "verb": "create",
            "objectRef": { "resource": "clusterrolebindings", "name": "ops-admin" },
            "requestObject": { "roleRef": { "name": "cluster-admin" } },
        }))
        .to_string(),
        audit_event(json!({
            "verb": "list",
            "user": { "username": "system:serviceaccount:kube-system:job-controller" },
            "objectRef": { "resource": "secrets" },
            "responseStatus": { "code": 403 },
        }))
        .to_string(),
    ]
}

#[test]
fn the_prefilter_keeps_the_control_planes_routine_audit_records_out_but_not_its_refusals_or_privileged_pods(
) {
    let lease = audit_event(json!({
        "verb": "update",
        "user": { "username": "system:node:node-1" },
        "objectRef": { "resource": "leases" },
    }))
    .to_string();
    let controller_secret_read = audit_event(json!({
        "verb": "get",
        "user": { "username": "system:kube-controller-manager" },
        "objectRef": { "resource": "secrets" },
    }))
    .to_string();
    let lines = kubernetes_lines();

    assert!(!matches_security_log_prefilter(&lease));
    assert!(!matches_security_log_prefilter(&controller_secret_read));
    assert!(matches_security_log_prefilter(&lines[3]));
    assert!(matches_security_log_prefilter(&lines[1]));
}

#[test]
fn a_line_becomes_events_of_its_format() {
    for (format, line) in event_lines() {
        let events = parse(&line);

        assert!(!events.is_empty(), "{line}");

        for event in &events {
            assert_eq!(format_of(event), format.as_str(), "{line}");
        }
    }
}

#[test]
fn lines_that_hold_no_security_record_are_no_events() {
    assert!(parse(&audit_event(json!({ "verb": "get" })).to_string()).is_empty());

    for line in NOT_SSH_SIGN_INS
        .iter()
        .chain(NOT_SUDO_LINES.iter())
        .chain(["GET /index.html 200", "INFO order 1234 shipped"].iter())
        .chain(device_lines::NOT_KEPT.iter())
    {
        assert!(parse(line).is_empty(), "{line:?}");
    }
}

#[test]
fn every_format_has_its_name_vendor_product_and_example() {
    let mut names: Vec<&str> = SECURITY_LOG_FORMATS.iter().map(|f| f.as_str()).collect();
    names.sort_unstable();
    names.dedup();

    assert_eq!(names.len(), 15);

    for format in SECURITY_LOG_FORMATS {
        assert_eq!(SecurityLogFormat::parse(format.as_str()), Some(format));
        assert!(!format.product_name().is_empty());
        assert!(!format.example().is_empty());
    }
}

#[test]
fn each_ported_formats_example_line_is_one_the_parsers_read_as_that_format() {
    for format in ported_security_log_formats() {
        let events = parse(format.example());

        assert!(!events.is_empty(), "{format}");
        assert_eq!(format_of(&events[0]), format.as_str());
    }
}

#[test]
fn the_formats_not_ported_make_no_event_yet() {
    for format in SECURITY_LOG_FORMATS {
        if ported_security_log_formats().contains(&format) {
            continue;
        }

        for event in parse(format.example()) {
            assert!(
                ported_security_log_formats()
                    .iter()
                    .any(|ported| ported.as_str() == format_of(&event)),
                "{format}'s example made a {} event",
                format_of(&event)
            );
        }
    }
}

#[test]
fn the_prefilter_lets_every_line_a_parser_reads_through() {
    for (_, line) in event_lines() {
        assert!(matches_security_log_prefilter(&line), "{line}");
    }
}

#[test]
fn the_prefilter_holds_every_line_the_parsers_turn_into_events_across_thousands_of_generated_lines()
{
    let alphabet = [
        "Failed password for ",
        "Failed publickey for ",
        "Accepted password for ",
        "invalid user ",
        "Invalid user ",
        "root",
        "admin",
        " from ",
        "203.0.113.7",
        "2001:db8::1",
        " port ",
        "22",
        " ssh2",
        "alice",
        " : ",
        "TTY=pts/0",
        " ; ",
        "USER=root",
        " ; COMMAND=",
        "/bin/bash",
        "3 incorrect password attempts",
        "\"GET ",
        " HTTP/1.1\" ",
        "200 ",
        "/item?id=1' or 1=1",
        "../../",
        "${jndi:ldap://x}",
        "union select ",
        " ",
        "\"",
    ];
    let mut parsed = 0;

    for text in generated_texts(20000, 8812, &alphabet, 14) {
        if !parse_security_log_line(&log_line(&text)).is_empty() {
            parsed += 1;
            assert!(matches_security_log_prefilter(&text), "{text:?}");
        }
    }

    // The alphabet is built to make sign-ins, sudo lines and attacks often: Node's SSH,
    // sudo and web attack parsers read 11,262 of these texts, and so do these.
    assert_eq!(parsed, 11262);
}

#[test]
fn the_prefilters_words_are_lowercase_as_the_case_insensitive_match_needs() {
    let prefilter = security_log_prefilter();
    let mut words: Vec<&String> = prefilter.any_of.iter().collect();

    for group in &prefilter.groups {
        words.push(&group.requires);
        words.extend(group.requires_any_of.iter());
        words.extend(group.any_of.iter());
        words.extend(group.none_of.iter());
        words.extend(group.unless_any_of.iter());
    }

    for word in words {
        assert_eq!(*word, word.to_lowercase());
        assert!(!word.is_empty());
    }

    // multiSearchAnyCaseInsensitive takes at most 255 needles at once.
    assert!(prefilter.any_of.len() < 255);
}

#[test]
fn reading_a_long_line_takes_time_in_line_with_it() {
    let length = 400_000;
    let shapes = [
        (
            "many Failed markers",
            "Failed password for ".repeat(length / 20),
        ),
        (
            "many froms",
            format!("Failed password for {}", "x from ".repeat(length / 7)),
        ),
        (
            "many sudo fields",
            format!("a : {} ; COMMAND=/bin/ls", "TTY=x ; ".repeat(length / 8)),
        ),
        (
            "many quotes",
            format!("203.0.113.1 {}", "\"GET ".repeat(length / 5)),
        ),
        (
            "a JSON audit record that never closes",
            format!(
                "{{\"apiVersion\":\"audit.k8s.io/v1\",{}",
                "\"a\":\"b\",".repeat(length / 8)
            ),
        ),
        (
            "a CloudTrail record that never closes",
            format!("{{\"eventSource\":\"x\",{}", "\"a\":[1,".repeat(length / 7)),
        ),
        (
            "one endless word with an attack in it",
            format!("{}union select", "a".repeat(length)),
        ),
        ("many attack markers", "../../".repeat(length / 6)),
    ];

    for (name, line) in shapes {
        let started = Instant::now();
        parse_security_log_line(&log_line(&line));
        assert!(started.elapsed().as_millis() < 2000, "{name}");

        let started = Instant::now();
        matches_security_log_prefilter(&line);
        assert!(
            started.elapsed().as_millis() < 2000,
            "the prefilter on {name}"
        );
    }
}

#[test]
fn a_lines_own_attributes_never_leak_into_another_lines_event() {
    let first = parse_security_log_line(&log_line_attrs(
        ssh_lines::FAILED_PASSWORD_ROOT,
        json!({ "host.name": "a" }),
    ));
    let second = parse_security_log_line(&log_line_attrs(
        ssh_lines::FAILED_PASSWORD_ROOT,
        json!({ "host.name": "b" }),
    ));

    assert_eq!(first[0].target_host, "a");
    assert_eq!(second[0].target_host, "b");
}

#[test]
fn an_event_carries_the_record_its_log_was_sent_under() {
    let host_id = "0192f1a0-0000-7000-8000-0000000000aa";
    let events = parse_security_log_line(&SecurityLogLine {
        resource_id: Some(format!(" {host_id} ")),
        resource_type: Some("Host".to_owned()),
        ..log_line(ssh_lines::FAILED_PASSWORD_ROOT)
    });

    assert_eq!(
        events[0]
            .attributes
            .get(SECURITY_LOG_RESOURCE_ID_ATTRIBUTE)
            .and_then(Value::as_str),
        Some(host_id)
    );
    assert_eq!(
        events[0]
            .attributes
            .get(SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE)
            .and_then(Value::as_str),
        Some("Host")
    );
}

#[test]
fn a_log_sent_under_no_record_connects_its_event_to_nothing() {
    for (resource_id, resource_type) in [
        (None, None),
        (Some("project-1"), Some("Host")),
        (Some("0192f1a0-0000-7000-8000-0000000000aa"), Some(" ")),
    ] {
        let events = parse_security_log_line(&SecurityLogLine {
            resource_id: resource_id.map(str::to_owned),
            resource_type: resource_type.map(str::to_owned),
            ..log_line(ssh_lines::FAILED_PASSWORD_ROOT)
        });

        assert_eq!(events.len(), 1);
        assert!(!events[0]
            .attributes
            .contains_key(SECURITY_LOG_RESOURCE_ID_ATTRIBUTE));
        assert!(!events[0]
            .attributes
            .contains_key(SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE));
    }
}

#[test]
fn an_empty_line_is_no_event() {
    assert!(parse_security_log_line(&log_line("")).is_empty());
}

#[test]
fn the_prefilter_holds_cef_and_leef_lines_of_every_name_severity_action_and_separator() {
    let mut random = SeededRandom::new(5150);
    let names = [
        "Traffic",
        "Port Scan",
        "Web attack",
        "Admin log in",
        "vpn sign-in",
        "system,error",
        "Tunnel down",
        "Bad\\|name",
        "",
    ];
    let severities = ["1", "3", "7", "10", "High", "Very-High", "Low", " 8 ", "x"];
    let actions = [
        "block",
        "allow",
        "reset-both",
        "alert",
        "Accept",
        "Prevent",
        "",
    ];
    let values = [
        "203.0.113.7",
        "192.0.2.1",
        "22",
        "user guest login failure",
        "/a?b\\=c",
        "two words",
        "",
    ];
    let keys = [
        "src", "dst", "dpt", "msg", "request", "cat", "suser", "outcome", "sev",
    ];
    let mut held = 0;

    for _ in 0..20000 {
        let is_cef = random.below(2) == 0;
        let separator = if is_cef {
            " "
        } else {
            ["\t", "^", " "][random.below(3)]
        };
        let mut pairs: Vec<String> = Vec::new();
        let pair_count = random.below(5);

        if random.below(3) != 0 {
            let action = actions[random.below(actions.len())];
            pairs.push(format!(
                "{}={action}",
                if is_cef { "act" } else { "action" }
            ));
        }

        for _ in 0..pair_count {
            let key = keys[random.below(keys.len())];
            let value = values[random.below(values.len())];
            pairs.push(format!("{key}={value}"));
        }

        if !is_cef && random.below(2) == 0 {
            pairs.push(format!(
                "sev={}",
                severities[random.below(severities.len())]
            ));
        }

        let prefix = ["", "<134>", "Oct 30 10:00:00 fw-01 "][random.below(3)];
        let line = if is_cef {
            let class_id = random.below(1000);
            let name = names[random.below(names.len())];
            let severity = severities[random.below(severities.len())];

            format!(
                "{prefix}CEF:0|Acme|Gateway|1.0|{class_id}|{name}|{severity}|{}",
                pairs.join(separator)
            )
        } else {
            let name = names[random.below(names.len())];
            let (version, separator_field) = if separator == "\t" {
                ("1.0", String::new())
            } else {
                ("2.0", format!("{separator}|"))
            };

            format!(
                "{prefix}LEEF:{version}|Acme|Gateway|1.0|{name}|{separator_field}{}",
                pairs.join(separator)
            )
        };

        if !parse_security_log_line(&log_line(&line)).is_empty() {
            held += 1;
            assert!(matches_security_log_prefilter(&line), "{line:?}");
        }
    }

    // Node's parsers read 15,184 of these lines, and so do these.
    assert_eq!(held, 15184);
}
