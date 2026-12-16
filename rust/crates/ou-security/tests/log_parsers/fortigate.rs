//! `FortiGateLogParser.test.ts`: Fortinet FortiGate's own syslog - `key=value` pairs - becomes
//! the security event its kind is (an IPS or antivirus finding, a page or session blocked, a
//! sign-in, a configuration change) or stays a log, and every line kept passes the database's
//! prefilter.

use std::time::Instant;

use chrono::SecondsFormat;
use ou_security::log_parsers::fortigate::{
    fortigate_prefilter_groups, parse, read_fortigate_pairs, read_fortigate_record, read_pair,
    ui_address, FORTIGATE_BLOCK_ACTIONS, FORTIGATE_THREAT_SUBTYPES,
};
use ou_security::log_parsers::{
    matches_security_log_prefilter, parse_security_log_line, SECURITY_LOG_FORMAT_ATTRIBUTE,
};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::Value;

use super::common::{log_line, SeededRandom};
use super::firewall_fixtures::{fortigate_line, lines};

fn parse_line(body: &str) -> Vec<NormalizedEvent> {
    parse(&log_line(body))
}

fn only(name: &str) -> NormalizedEvent {
    let mut events = parse_line(&fortigate_line(name));

    assert_eq!(events.len(), 1, "{name}");

    events.remove(0)
}

fn attribute<'a>(event: &'a NormalizedEvent, key: &str) -> Option<&'a str> {
    event.attributes.get(key).and_then(Value::as_str)
}

fn iso(event: &NormalizedEvent) -> String {
    event.time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

#[test]
fn quoted_values_keep_their_spaces_bare_values_end_at_a_space_keys_are_lowercase() {
    assert_eq!(
        read_fortigate_pairs(
            "date=2026-10-30 Logid=\"0100032002\" msg=\"Administrator admin login failed\" user=admin"
        ),
        pairs(&[
            ("date", "2026-10-30"),
            ("logid", "0100032002"),
            ("msg", "Administrator admin login failed"),
            ("user", "admin"),
        ])
    );
}

#[test]
fn an_escaped_quote_inside_a_value_is_part_of_it_the_first_of_two_keys_is_kept() {
    assert_eq!(
        read_fortigate_pairs("msg=\"say \\\"hi\\\" now\" user=a user=b"),
        pairs(&[("msg", "say \"hi\" now"), ("user", "a")])
    );
}

#[test]
fn a_key_starts_the_line_or_follows_a_space_a_pair_inside_a_value_is_not_a_key() {
    assert_eq!(
        read_fortigate_pairs("url=\"/a?b=c&d=e\" x=1"),
        pairs(&[("url", "/a?b=c&d=e"), ("x", "1")])
    );
    assert_eq!(
        read_fortigate_pairs("<185>date=2026-10-30 logid=1"),
        pairs(&[("logid", "1")])
    );
}

#[test]
fn a_record_needs_a_log_id_a_type_and_the_device_that_wrote_it() {
    assert_eq!(
        read_fortigate_record(&fortigate_line("ips"))
            .as_deref()
            .map(|pairs| read_pair(pairs, "subtype").to_owned()),
        Some("ips".to_owned())
    );
    assert_eq!(read_fortigate_record("logid=1 type=utm"), None);
    assert_eq!(read_fortigate_record("devname=\"x\" type=utm"), None);
    assert_eq!(read_fortigate_record("just text"), None);
}

#[test]
fn an_interface_names_the_address_an_administrator_came_from() {
    assert_eq!(ui_address("https(203.0.113.7)"), "203.0.113.7");
    assert_eq!(ui_address("GUI(198.51.100.23)"), "198.51.100.23");
    assert_eq!(ui_address("console"), "");
    assert_eq!(ui_address("ssh(127.0.0.1)"), "");
}

#[test]
fn an_ips_signature_is_a_detection_finding_with_the_attacks_name_id_and_severity() {
    let event = only("ips");

    assert_eq!(event.class_name, "Detection Finding");
    assert_eq!(event.activity_name, "Create");
    assert_eq!(event.status_name, "Blocked");
    assert_eq!(event.severity_name, "Critical");
    assert_eq!(
        event.rule_name,
        "Apache.Log4j.Error.Log.Remote.Code.Execution"
    );
    assert_eq!(event.rule_id, "51006");
    assert_eq!(event.vendor_name, "Fortinet");
    assert_eq!(event.product_name, "FortiGate");
    assert_eq!(event.principal_ip, "203.0.113.7");
    assert_eq!(event.target_ip, "192.0.2.20");
    assert_eq!(event.target_port, 80);
    assert_eq!(
        event.message,
        "Apache.Log4j.Error.Log.Remote.Code.Execution from 203.0.113.7 to 192.0.2.20:80 (dropped)"
    );
    assert_eq!(
        attribute(&event, SECURITY_LOG_FORMAT_ATTRIBUTE),
        Some("fortigate")
    );
    assert_eq!(attribute(&event, "fortigate.attackid"), Some("51006"));
    assert_eq!(iso(&event), "2026-10-30T10:00:00.123Z");
}

#[test]
fn a_virus_found_and_an_anomaly_are_findings_by_their_own_names() {
    let virus = only("virus");

    assert_eq!(virus.rule_name, "W32/Agent.ABC!tr");
    assert_eq!(virus.rule_id, "8015001");
    assert_eq!(virus.status_name, "Blocked");
    assert_eq!(virus.principal_user, "alice");
    assert_eq!(virus.target_resource, "http://203.0.113.80/invoice.exe");
    assert_eq!(virus.severity_name, "Medium");

    let anomaly = only("anomaly");

    assert_eq!(anomaly.rule_name, "tcp_syn_flood");
    assert_eq!(anomaly.severity_name, "Critical");
}

#[test]
fn a_web_page_the_web_filter_blocked_is_a_refused_request_one_it_passed_stays_a_log() {
    let event = only("webfilterBlocked");

    assert_eq!(event.class_name, "HTTP Activity");
    assert_eq!(event.activity_name, "Request");
    assert_eq!(event.status_name, "Blocked");
    assert_eq!(event.principal_user, "alice");
    assert_eq!(event.target_host, "malware.example");
    assert_eq!(event.target_resource, "/payload");
    assert_eq!(
        event.message,
        "Request to malware.example/payload blocked from 192.0.2.10 (Malicious Websites)"
    );
    assert_eq!(parse_line(&fortigate_line("webfilterPassthrough")), []);
    assert_eq!(parse_line(&fortigate_line("appControlPass")), []);
}

#[test]
fn a_denied_session_is_refused_network_activity_an_accepted_one_stays_a_log() {
    let event = only("trafficDeny");

    assert_eq!(event.class_name, "Network Activity");
    assert_eq!(event.activity_name, "Refuse");
    assert_eq!(event.status_name, "Blocked");
    assert_eq!(event.principal_ip, "203.0.113.99");
    assert_eq!(event.target_ip, "192.0.2.5");
    assert_eq!(event.target_port, 3389);
    assert_eq!(
        event.message,
        "RDP from 203.0.113.99 to 192.0.2.5:3389 blocked (deny, policy 0)"
    );
    assert_eq!(parse_line(&fortigate_line("trafficAccept")), []);
}

#[test]
fn an_administrators_and_an_ssl_vpn_users_sign_ins_are_authentications_a_logout_is_not() {
    let failed = only("adminLoginFailed");

    assert_eq!(failed.class_name, "Authentication");
    assert_eq!(failed.status_name, "Failure");
    assert_eq!(failed.severity_name, "Low");
    assert_eq!(failed.principal_user, "admin");
    assert_eq!(failed.principal_ip, "203.0.113.7");
    assert_eq!(failed.target_host, "FGT60F");
    assert_eq!(
        failed.message,
        "Admin login failed for admin from 203.0.113.7 on FGT60F: passwd_invalid"
    );

    let succeeded = only("adminLoginSucceeded");

    assert_eq!(succeeded.status_name, "Success");
    assert_eq!(succeeded.principal_ip, "198.51.100.23");

    let vpn = only("sslVpnLoginFailed");

    assert_eq!(vpn.status_name, "Failure");
    assert_eq!(vpn.principal_user, "alice");
    assert_eq!(vpn.principal_ip, "203.0.113.44");
    assert_eq!(parse_line(&fortigate_line("adminLogout")), []);
}

#[test]
fn an_administrators_configuration_change_is_api_activity_naming_what_changed() {
    let event = only("configChanged");

    assert_eq!(event.class_name, "API Activity");
    assert_eq!(event.activity_name, "Edit");
    assert_eq!(event.principal_user, "admin");
    assert_eq!(event.principal_ip, "198.51.100.23");
    assert_eq!(event.target_resource, "firewall.policy 7");
    assert_eq!(
        event.message,
        "admin edit firewall.policy 7 from 198.51.100.23 on FGT60F"
    );
}

#[test]
fn a_routine_system_message_stays_a_log() {
    assert_eq!(parse_line(&fortigate_line("systemPerformance")), []);
}

#[test]
fn older_fortios_fewer_quotes_read_the_same() {
    let event = only("olderIps");

    assert_eq!(event.rule_name, "SQL.Injection");
    assert_eq!(event.status_name, "Detected");
    assert_eq!(event.severity_name, "High");
    assert_eq!(event.target_host, "");
    assert_eq!(iso(&event), "2026-10-30T10:00:14.000Z");
}

#[test]
fn the_whole_parser_chain_reads_a_fortigate_record_as_fortigate() {
    let events = parse_security_log_line(&log_line(&fortigate_line("adminLoginFailed")));

    assert_eq!(events.len(), 1);
    assert_eq!(
        events
            .first()
            .and_then(|event| attribute(event, SECURITY_LOG_FORMAT_ATTRIBUTE)),
        Some("fortigate")
    );
}

#[test]
fn the_prefilter_holds_every_record_kept() {
    for (name, line) in lines("fortigateLines") {
        if !parse_line(&line).is_empty() {
            assert!(matches_security_log_prefilter(&line), "{name}");
        }
    }
}

#[test]
fn its_prefilter_words_are_lowercase_within_what_one_query_takes() {
    for (requires, any_of) in fortigate_prefilter_groups() {
        for word in std::iter::once(&requires).chain(any_of.iter()) {
            assert_eq!(*word, word.to_lowercase());
        }

        assert!(any_of.len() < 255);
    }
}

#[test]
fn across_thousands_of_generated_records_of_every_type_subtype_action_and_quoting() {
    let mut random = SeededRandom::new(7001);
    let types = ["utm", "UTM", "traffic", "event", "other"];
    let subtypes: Vec<&str> = FORTIGATE_THREAT_SUBTYPES
        .iter()
        .copied()
        .chain([
            "webfilter",
            "app-ctrl",
            "dns",
            "forward",
            "system",
            "vpn",
            "user",
        ])
        .collect();
    let actions: Vec<&str> = FORTIGATE_BLOCK_ACTIONS
        .iter()
        .copied()
        .chain([
            "accept",
            "passthrough",
            "pass",
            "login",
            "logout",
            "Edit",
            "Add",
            "ssl-login-fail",
            "",
        ])
        .collect();
    let descriptions = [
        "Admin login failed",
        "Admin login successful",
        "Admin logout successful",
        "SSL VPN login fail",
        "Authentication success",
        "Object attribute configured",
        "System performance statistics",
        "",
    ];
    let mut kept = 0;

    // Node's `quote(value)` draws after its value is picked: `type=${quote(pick(types))}`.
    let quoted = |random: &mut SeededRandom, value: String| {
        if random.below(2) == 0 {
            format!("\"{value}\"")
        } else {
            value
        }
    };

    for _ in 0..20000 {
        let mut pairs: Vec<String> = Vec::new();

        pairs.push(format!(
            "logid={}",
            quoted(&mut random, "0100032002".to_owned())
        ));
        let log_type = types[random.below(types.len())].to_owned();
        pairs.push(format!("type={}", quoted(&mut random, log_type)));
        let subtype = subtypes[random.below(subtypes.len())].to_owned();
        pairs.push(format!("subtype={}", quoted(&mut random, subtype)));
        pairs.push(format!(
            "devname={}",
            quoted(&mut random, "FGT60F".to_owned())
        ));

        if random.below(3) != 0 {
            let action = actions[random.below(actions.len())].to_owned();
            pairs.push(format!("action={}", quoted(&mut random, action)));
        }

        if random.below(2) == 0 {
            pairs.push(format!(
                "logdesc=\"{}\"",
                descriptions[random.below(descriptions.len())]
            ));
        }

        if random.below(3) == 0 {
            pairs.push(format!(
                "cfgpath={}",
                quoted(&mut random, "firewall.policy".to_owned())
            ));
        }

        pairs.push("srcip=203.0.113.7".to_owned());
        pairs.push("dstip=192.0.2.5".to_owned());

        for shuffle in (1..pairs.len()).rev() {
            let other = random.below(shuffle + 1);
            pairs.swap(shuffle, other);
        }

        let prefixes = ["", "<185>", "Oct 30 10:00:00 fw-01 "];
        let line = format!(
            "{}{}",
            prefixes[random.below(prefixes.len())],
            pairs.join(" ")
        );

        if !parse_line(&line).is_empty() {
            kept += 1;
            assert!(matches_security_log_prefilter(&line), "{line}");
        }
    }

    // As many as Node keeps of the same records.
    assert!(kept > 3000);
    assert_eq!(kept, 6023);
}

#[test]
fn a_long_line_of_keys_of_one_quoted_value_and_of_equals_signs_is_read_in_time() {
    let keys = format!("logid=1 type=utm devname=x {}", "a=b ".repeat(100_000));
    let quoted = format!("logid=1 type=utm devname=x msg=\"{}", "x".repeat(400_000));
    let equals = format!("logid=1 type=utm devname=x {}", "=".repeat(400_000));
    let escapes = format!(
        "logid=1 type=utm devname=x msg=\"{}\"",
        "\\".repeat(400_000)
    );
    let started = Instant::now();

    parse_line(&keys);
    parse_line(&quoted);
    parse_line(&equals);
    parse_line(&escapes);

    assert!(started.elapsed().as_millis() < 2000);
}
