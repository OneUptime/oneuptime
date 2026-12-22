//! `CiscoAsaLogParser.test.ts`: Cisco ASA's and Firepower Threat Defense's own syslog -
//! `%ASA-level-id: text` - becomes the security event its message id is (a denied
//! connection, an attack dropped, a finding, a sign-in, a command, a privilege change) or
//! stays a log, and every message kept passes the database's prefilter.

use std::time::Instant;

use ou_security::log_parsers::cisco_asa::{
    cisco_asa_message_ids, cisco_asa_prefilter_groups, parse, read_asa_endpoint,
    read_cisco_asa_message, read_threat_detection_name, AsaEndpoint, CiscoAsaKind,
};
use ou_security::log_parsers::{
    matches_security_log_prefilter, parse_security_log_line, SECURITY_LOG_FORMAT_ATTRIBUTE,
};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::Value;

use super::common::{log_line, SeededRandom};
use super::firewall_fixtures::{asa_line, lines};

fn parse_line(body: &str) -> Vec<NormalizedEvent> {
    parse(&log_line(body))
}

fn only_line(body: &str) -> NormalizedEvent {
    let mut events = parse_line(body);

    assert_eq!(events.len(), 1, "{body}");

    events.remove(0)
}

fn only(name: &str) -> NormalizedEvent {
    only_line(&asa_line(name))
}

fn attribute<'a>(event: &'a NormalizedEvent, key: &str) -> Option<&'a str> {
    event.attributes.get(key).and_then(Value::as_str)
}

fn endpoint(interface: &str, ip: &str, port: i32) -> AsaEndpoint {
    AsaEndpoint {
        interface: interface.to_owned(),
        ip: ip.to_owned(),
        port,
    }
}

#[test]
fn a_messages_prefix_level_and_id_are_read_after_any_syslog_header() {
    let message = read_cisco_asa_message(&asa_line("aclDeny"));

    assert_eq!(
        message.as_ref().map(|message| (
            message.product_name,
            message.level,
            message.id.as_str(),
            message.kind
        )),
        Some(("Cisco ASA", 4, "106023", CiscoAsaKind::Denied))
    );

    let ftd = read_cisco_asa_message(&asa_line("ftdAclDeny"));

    assert_eq!(
        ftd.as_ref()
            .map(|message| (message.product_name, message.id.as_str())),
        Some(("Cisco Firepower Threat Defense", "106023"))
    );
}

#[test]
fn a_message_not_read_or_one_only_shaped_like_one_is_none() {
    for line in [
        asa_line("built"),
        asa_line("teardown"),
        "%ASA-x-106023: Deny tcp".to_owned(),
        "%ASA-4-1060230: Deny tcp".to_owned(),
        "%ASA-4-10602: Deny tcp".to_owned(),
        "ASA-4-106023 Deny tcp".to_owned(),
        String::new(),
    ] {
        assert_eq!(
            (line.as_str(), read_cisco_asa_message(&line)),
            (line.as_str(), None)
        );
    }
}

#[test]
fn an_endpoint_is_read_in_each_way_cisco_writes_one() {
    assert_eq!(
        read_asa_endpoint("outside:203.0.113.7/52314"),
        endpoint("outside", "203.0.113.7", 52314)
    );
    assert_eq!(
        read_asa_endpoint("outside/203.0.113.7(52314)"),
        endpoint("outside", "203.0.113.7", 52314)
    );
    assert_eq!(
        read_asa_endpoint("203.0.113.7/52314"),
        endpoint("", "203.0.113.7", 52314)
    );
    assert_eq!(read_asa_endpoint("(10.0.0.1)"), endpoint("", "10.0.0.1", 0));
    assert_eq!(
        read_asa_endpoint("inside:2001:db8:1::5/443"),
        endpoint("inside", "2001:db8:1::5", 443)
    );
    assert_eq!(
        read_asa_endpoint("2001:db8::7/443"),
        endpoint("", "2001:db8::7", 443)
    );
    assert_eq!(
        read_asa_endpoint("outside:192.0.2.1/22,"),
        endpoint("outside", "192.0.2.1", 22)
    );
    assert_eq!(read_asa_endpoint("not-an-address"), endpoint("", "", 0));
}

#[test]
fn a_connection_an_access_list_denied_is_refused_network_activity_naming_the_list() {
    let event = only("aclDeny");

    assert_eq!(event.class_name, "Network Activity");
    assert_eq!(event.activity_name, "Refuse");
    assert_eq!(event.status_name, "Blocked");
    assert_eq!(event.severity_name, "Low");
    assert_eq!(event.vendor_name, "Cisco");
    assert_eq!(event.product_name, "Cisco ASA");
    assert_eq!(event.rule_id, "106023");
    assert_eq!(event.rule_name, "outside_access_in");
    assert_eq!(event.principal_ip, "203.0.113.7");
    assert_eq!(event.target_ip, "192.0.2.5");
    assert_eq!(event.target_port, 443);
    assert_eq!(
        event.message,
        "TCP connection from 203.0.113.7 to 192.0.2.5:443 denied by outside_access_in"
    );

    for (key, value) in [
        ("asa.message_id", "106023"),
        ("asa.severity", "4"),
        ("asa.src_interface", "outside"),
        ("asa.dst_interface", "inside"),
        ("asa.acl", "outside_access_in"),
        (SECURITY_LOG_FORMAT_ATTRIBUTE, "cisco-asa"),
    ] {
        assert_eq!((key, attribute(&event, key)), (key, Some(value)));
    }
}

#[test]
fn an_access_lists_denied_hit_is_read_its_permitted_hit_stays_a_log() {
    let event = only("aclDeniedHit");

    assert_eq!(event.principal_ip, "203.0.113.7");
    assert_eq!(event.target_ip, "192.0.2.5");
    assert_eq!(event.target_port, 22);
    assert_eq!(event.rule_name, "outside_access_in");
    assert_eq!(parse_line(&asa_line("aclPermittedHit")), []);
}

#[test]
fn denials_at_the_edge_and_to_the_asa_itself() {
    assert_eq!(
        only("inboundDenied").message,
        "TCP connection from 203.0.113.7 to 192.0.2.5:23 denied"
    );
    assert_eq!(only("udpDenied").target_port, 161);

    let icmp = only("icmpDenied");

    assert_eq!(icmp.principal_ip, "203.0.113.7");
    assert_eq!(icmp.target_ip, "192.0.2.5");
    assert_eq!(
        icmp.message,
        "ICMP connection from 203.0.113.7 to 192.0.2.5 denied"
    );

    let to_the_box = only("toTheBoxDenied");

    assert_eq!(to_the_box.target_ip, "192.0.2.1");
    assert_eq!(to_the_box.target_port, 22);
    assert_eq!(
        to_the_box.message,
        "TCP connection from 203.0.113.7 to 192.0.2.1:22 denied"
    );
}

#[test]
fn an_attack_the_asa_dropped_is_medium_in_its_own_words() {
    let spoof = only("spoof");

    assert_eq!(spoof.severity_name, "Medium");
    assert_eq!(spoof.principal_ip, "10.0.0.1");
    assert_eq!(
        spoof.message,
        "The ASA denied a spoofed packet from 10.0.0.1 to 192.0.2.5"
    );
    assert_eq!(
        only("landAttack").message,
        "The ASA denied a land attack from 192.0.2.5 to 192.0.2.5"
    );
    assert_eq!(
        only("teardrop").message,
        "The ASA denied a teardrop attack from 203.0.113.7 to 192.0.2.5"
    );
    assert_eq!(
        only("reversePath").message,
        "The ASA denied a packet that failed its reverse path check from 203.0.113.7 to 192.0.2.5"
    );
}

#[test]
fn threat_detection_ips_signatures_and_the_botnet_traffic_filter_are_findings() {
    let scanning = only("scanning");

    assert_eq!(scanning.class_name, "Detection Finding");
    assert_eq!(scanning.status_name, "Detected");
    assert_eq!(scanning.severity_name, "Medium");
    assert_eq!(
        scanning.rule_name,
        "Threat detection: [ Scanning] drop rate-1 exceeded"
    );
    assert_eq!(only("attackingHost").principal_ip, "203.0.113.7");

    let shunned = only("shunned");

    assert_eq!(shunned.status_name, "Blocked");
    assert_eq!(shunned.principal_ip, "203.0.113.7");

    let ips = only("ips");

    assert_eq!(ips.rule_name, "IPS:2000 ICMP Echo Reply");
    assert_eq!(ips.principal_ip, "203.0.113.7");
    assert_eq!(ips.target_ip, "192.0.2.5");

    let botnet = only("botnet");

    assert_eq!(botnet.rule_name, "Botnet traffic filter: Malware");
    assert_eq!(botnet.severity_name, "Critical");
    assert_eq!(botnet.principal_ip, "203.0.113.66");
    assert_eq!(botnet.target_ip, "192.0.2.5");
    assert_eq!(botnet.target_port, 443);
    assert_eq!(attribute(&botnet, "asa.threat_level"), Some("very-high"));
}

#[test]
fn a_threat_detection_finding_is_named_the_same_whichever_host_it_is_about() {
    let rest = "Current burst rate is 200 per second, max configured rate is 100; Current average rate is 120 per second, max configured rate is 80; Cumulative total count is 72000";
    let attacking = only("attackingHost");

    assert_eq!(attacking.rule_name, "Threat detection: host is attacking");
    assert_eq!(attacking.principal_ip, "203.0.113.7");
    assert_eq!(attacking.target_ip, "");
    assert_eq!(
        attacking.message,
        "Threat detection: host is attacking from 203.0.113.7"
    );
    assert_eq!(
        only_line(&format!(
            "%ASA-4-733101: Host 198.51.100.9 is attacking. {rest}"
        ))
        .rule_name,
        attacking.rule_name
    );

    let targeted = only_line(&format!(
        "%ASA-4-733101: Host 192.0.2.5 is targeted. {rest}"
    ));

    assert_eq!(targeted.rule_name, "Threat detection: host is targeted");
    assert_eq!(targeted.principal_ip, "");
    assert_eq!(targeted.target_ip, "192.0.2.5");
    assert_eq!(
        targeted.message,
        "Threat detection: host is targeted to 192.0.2.5"
    );

    let subnet = only_line(&format!(
        "%ASA-4-733101: Subnet 203.0.113.0 is attacking. {rest}"
    ));

    assert_eq!(subnet.rule_name, "Threat detection: subnet is attacking");
    assert_eq!(subnet.principal_ip, "203.0.113.0");

    let shunned = only("shunned");

    assert_eq!(
        shunned.rule_name,
        "Threat detection: host added to the shun list"
    );
    assert_eq!(shunned.principal_ip, "203.0.113.7");
    assert_eq!(shunned.target_ip, "");

    let average = only_line(
        "%ASA-4-733104: TCP Intercept SYN flood attack detected to 192.0.2.10/80 (real 10.0.0.10/80). Average rate of 400 SYNs/sec exceeded the threshold of 300.",
    );

    assert_eq!(average.class_name, "Detection Finding");
    assert_eq!(
        average.rule_name,
        "Threat detection: TCP Intercept SYN flood, average rate exceeded"
    );
    assert_eq!(average.target_ip, "192.0.2.10");
    assert_eq!(average.target_port, 80);

    let burst = only_line(
        "%ASA-4-733105: TCP Intercept SYN flood attack detected to 192.0.2.11/443 (real 10.0.0.11/443). Burst rate of 250 SYNs/sec exceeded the threshold of 200.",
    );

    assert_eq!(
        burst.rule_name,
        "Threat detection: TCP Intercept SYN flood, burst rate exceeded"
    );
    assert_eq!(burst.target_ip, "192.0.2.11");
    assert_eq!(burst.target_port, 443);
    assert_eq!(
        read_threat_detection_name(
            "733100",
            "[ Port Scan] drop rate-2 exceeded. Current burst rate is 3 per second"
        ),
        "Threat detection: [ Port Scan] drop rate-2 exceeded"
    );
    assert_eq!(
        read_threat_detection_name("733100", "[ Scanning] drop rate-1 exceeded"),
        "Threat detection: [ Scanning] drop rate-1 exceeded"
    );
}

#[test]
fn sign_ins_failed_or_not_with_the_user_and_address_each_message_gives() {
    let rejected = only("aaaRejected");

    assert_eq!(rejected.class_name, "Authentication");
    assert_eq!(rejected.status_name, "Failure");
    assert_eq!(rejected.principal_user, "");
    assert_eq!(rejected.principal_ip, "203.0.113.7");
    assert_eq!(
        rejected.message,
        "Failed AAA sign-in from 203.0.113.7 on the ASA: AAA failure"
    );

    let local = only("aaaLocalRejected");

    assert_eq!(local.status_name, "Failure");
    assert_eq!(local.principal_user, "alice");
    assert_eq!(local.principal_ip, "203.0.113.7");

    let succeeded = only("aaaSucceeded");

    assert_eq!(succeeded.status_name, "Success");
    assert_eq!(succeeded.principal_user, "bob");

    let any_connect = only("anyConnectStarted");

    assert_eq!(any_connect.status_name, "Success");
    assert_eq!(any_connect.principal_user, "bob");
    assert_eq!(any_connect.principal_ip, "198.51.100.23");
    assert_eq!(
        any_connect.message,
        "AnyConnect sign-in for bob from 198.51.100.23 on the ASA"
    );

    let management = only("managementDenied");

    assert_eq!(management.status_name, "Failure");
    assert_eq!(management.principal_user, "admin");
    assert_eq!(management.principal_ip, "203.0.113.7");
    assert_eq!(
        management.message,
        "Failed management sign-in for admin from 203.0.113.7 on the ASA"
    );
    assert_eq!(only("managementPermitted").status_name, "Success");

    let user_failed = only("userAuthFailed");

    assert_eq!(user_failed.status_name, "Failure");
    assert_eq!(user_failed.principal_user, "admin");
    assert_eq!(user_failed.principal_ip, "203.0.113.7");
    assert_eq!(only("userAuthSucceeded").status_name, "Success");
}

#[test]
fn an_administrators_commands_and_privilege_level() {
    let executed = only("commandExecuted");

    assert_eq!(executed.class_name, "API Activity");
    assert_eq!(executed.principal_user, "admin");
    assert_eq!(executed.target_resource, "configure terminal");
    assert_eq!(
        executed.message,
        "admin ran 'configure terminal' on the ASA"
    );

    let from_ip = only("commandFromIp");

    assert_eq!(from_ip.principal_user, "admin");
    assert_eq!(from_ip.principal_ip, "198.51.100.23");
    assert_eq!(
        from_ip.target_resource,
        "access-list outside_access_in permit ip any any"
    );

    let privilege = only("privilegeChanged");

    assert_eq!(privilege.class_name, "User Access Management");
    assert_eq!(privilege.severity_name, "Low");
    assert_eq!(privilege.principal_user, "admin");
    assert_eq!(
        privilege.message,
        "admin's privilege level on the ASA changed to 15"
    );
}

#[test]
fn firepower_threat_defenses_messages_read_the_same_as_ftd() {
    let event = only("ftdAclDeny");

    assert_eq!(event.product_name, "Cisco Firepower Threat Defense");
    assert_eq!(event.target_port, 53);
    assert_eq!(event.rule_name, "CSM_FW_ACL_");
}

#[test]
fn an_ipv6_connection_keeps_its_addresses() {
    let event = only("ipv6Deny");

    assert_eq!(event.principal_ip, "2001:db8::7");
    assert_eq!(event.target_ip, "2001:db8:1::5");
    assert_eq!(event.target_port, 443);
}

#[test]
fn a_connection_built_or_torn_down_stays_a_log() {
    assert_eq!(parse_line(&asa_line("built")), []);
    assert_eq!(parse_line(&asa_line("teardown")), []);
}

#[test]
fn the_whole_parser_chain_reads_an_asa_message_as_the_asas() {
    let events = parse_security_log_line(&log_line(&asa_line("managementDenied")));

    assert_eq!(events.len(), 1);
    assert_eq!(
        events
            .first()
            .and_then(|event| attribute(event, SECURITY_LOG_FORMAT_ATTRIBUTE)),
        Some("cisco-asa")
    );
}

#[test]
fn the_prefilter_holds_every_message_kept() {
    for (name, line) in lines("asaLines") {
        if !parse_line(&line).is_empty() {
            assert!(matches_security_log_prefilter(&line), "{name}");
        }
    }
}

#[test]
fn every_message_read_is_asked_for_106100_only_when_it_says_denied() {
    let ids = cisco_asa_message_ids();

    assert_eq!(ids.len(), 35 + 51);

    for id in &ids {
        let asa = format!("%ASA-4-{id}: something denied happened");
        let ftd = format!("%FTD-4-{id}: something denied happened");

        assert_eq!((id, matches_security_log_prefilter(&asa)), (id, true));
        assert_eq!((id, matches_security_log_prefilter(&ftd)), (id, true));
    }

    assert!(!matches_security_log_prefilter(
        "%ASA-6-106100: access-list x permitted tcp"
    ));
}

#[test]
fn its_prefilter_words_are_lowercase_within_what_one_query_takes() {
    for (requires, any_of) in cisco_asa_prefilter_groups() {
        for word in std::iter::once(&requires).chain(any_of.iter()) {
            assert_eq!(*word, word.to_lowercase());
        }

        assert!(any_of.len() < 255);
    }
}

#[test]
fn across_thousands_of_generated_messages_of_every_id_level_and_wording() {
    let mut random = SeededRandom::new(1060);
    let ids: Vec<String> = cisco_asa_message_ids()
        .into_iter()
        .chain(["302013", "302014", "106015"].map(str::to_owned))
        .collect();
    // What follows each fixture's id: `line.slice(line.indexOf(": ", line.indexOf("%")) + 2)`.
    let texts: Vec<String> = lines("asaLines")
        .into_iter()
        .map(|(_, line)| {
            let percent = line.find('%').unwrap_or(0);
            let start = line[percent..]
                .find(": ")
                .map_or(1, |offset| percent + offset + 2);

            line[start..].to_owned()
        })
        .collect();
    let headers = ["", "<164>", "Oct 30 2026 10:00:00 asa01 : "];
    let prefixes = ["%ASA-", "%FTD-"];
    let mut kept = 0;

    for _ in 0..20000 {
        let header = headers[random.below(headers.len())];
        let prefix = prefixes[random.below(prefixes.len())];
        let level = random.below(8);
        let id = &ids[random.below(ids.len())];
        let text = &texts[random.below(texts.len())];
        let line = format!("{header}{prefix}{level}-{id}: {text}");

        if !parse_line(&line).is_empty() {
            kept += 1;
            assert!(matches_security_log_prefilter(&line), "{line}");
        }
    }

    // As many as Node keeps of the same messages.
    assert!(kept > 10000);
    assert_eq!(kept, 19146);
}

#[test]
fn a_long_line_after_a_message_id_of_prefixes_and_of_addresses_is_read_in_time() {
    let long_text = format!(
        "%ASA-4-106023: Deny tcp src {} dst x",
        "outside:".repeat(50_000)
    );
    let prefixes = "%ASA-".repeat(80_000);
    let words = format!("%ASA-6-113005: {}", "user = ".repeat(57_000));
    let brackets = format!("%ASA-6-113039: {}", "User <".repeat(66_000));
    let started = Instant::now();

    parse_line(&long_text);
    parse_line(&prefixes);
    parse_line(&words);
    parse_line(&brackets);

    assert!(started.elapsed().as_millis() < 2000);
}
