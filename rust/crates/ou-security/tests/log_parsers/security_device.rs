//! `SecurityDeviceLogParser.test.ts`: what security products send in CEF and LEEF becomes an
//! event when it is a threat, something blocked or detected, a sign-in, or rated High.

use std::time::Instant;

use chrono::SecondsFormat;
use ou_security::log_parsers::ocsf::OcsfSeverity;
use ou_security::log_parsers::security_device::{
    parse, read_action_status, read_device_severity, security_device_prefilter_words,
    BLOCK_ACTIONS, DETECT_ACTIONS, SIGN_IN_MARKERS, THREAT_MARKERS,
};
use ou_security::log_parsers::{
    matches_security_log_prefilter, parse_security_log_line, SECURITY_LOG_FORMAT_ATTRIBUTE,
};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{json, Value};

use super::common::{log_line, log_line_attrs, log_time};

/// `DEVICE_LINES`: the vendors' records, kept and not.
pub mod device_lines {
    pub const PALO_ALTO_THREAT: &str = "<14>Oct 30 10:00:00 PA-3220 CEF:0|Palo Alto Networks|PAN-OS|10.1.0|spyware|THREAT|5|rt=1730282400000 deviceExternalId=0123456789 src=192.0.2.10 dst=203.0.113.50 cs1Label=Rule cs1=allow-web suser=corp\\alice app=web-browsing spt=50100 dpt=443 proto=tcp act=reset-both request=evil.example/beacon cat=Cobalt Strike Beacon C2(86245)";
    pub const PALO_ALTO_DENY: &str = "CEF:0|Palo Alto Networks|PAN-OS|10.1.0|deny|TRAFFIC|1|rt=1730282400000 src=203.0.113.99 dst=192.0.2.5 spt=40000 dpt=3389 proto=tcp act=deny";
    pub const PALO_ALTO_ALLOW: &str = "CEF:0|Palo Alto Networks|PAN-OS|10.1.0|end|TRAFFIC|1|rt=1730282400000 src=192.0.2.10 dst=198.51.100.80 spt=50000 dpt=443 proto=tcp act=allow cs1Label=Rule cs1=allow-web";
    pub const FORTI_GATE_ACCEPT: &str = "CEF:0|Fortinet|Fortigate|v7.0.12|00013|traffic:forward accept|3|deviceExternalId=FGT60F act=accept src=192.0.2.10 dst=198.51.100.80 spt=50000 dpt=443 proto=6";
    pub const FORTI_GATE_IPS: &str = "CEF:0|Fortinet|Fortigate|v7.0.12|16384|utm:ips signature|5|deviceExternalId=FGT60F act=dropped src=203.0.113.7 dst=192.0.2.20 dpt=80 cs4Label=attack cs4=Apache.Log4j.Error.Log.Remote.Code.Execution";
    pub const FORTI_GATE_ADMIN_LOGIN_FAILED: &str = "CEF:0|Fortinet|Fortigate|v7.0.12|32002|event:system login failed|7|deviceExternalId=FGT60F duser=admin src=203.0.113.7 act=login outcome=failed msg=Administrator admin login failed from https(203.0.113.7) because of invalid password";
    pub const CHECK_POINT_DROP: &str = "CEF:0|Check Point|VPN-1 & FireWall-1|Check Point|Drop|Drop|Medium|act=Drop src=203.0.113.9 dst=192.0.2.30 spt=1234 dpt=22 proto=6";
    pub const IMPERVA_SQL_INJECTION: &str = "CEF:0|Imperva Inc.|SecureSphere|15.0|Protocol|SQL injection|High|act=block src=203.0.113.7 dst=10.0.0.5 dpt=443 request=/item?id\\=1' or 1\\=1 externalId=7718";
    pub const CROWD_STRIKE_DETECTION: &str = "CEF:0|CrowdStrike|FalconHost|1.0|DetectionSummaryEvent|Detection Summary Event|Medium|duser=alice dhost=WKS-07 fname=powershell.exe msg=Suspicious PowerShell";
    pub const TREND_MICRO_MALWARE: &str = "CEF:0|Trend Micro|Deep Security Agent|20.0|4000000|Eicar_test_file|6|cn1=1 cn1Label=Host ID dvchost=web-02 fname=Eicar.exe filePath=C:\\\\Windows\\\\Temp\\\\Eicar.exe act=Delete result=Delete msg=Realtime";
    pub const MIKRO_TIK_LOGIN_FAILURE: &str = "Oct  2 17:36:35 MikroTik CEF:0|MikroTik|hAP ax^2|7.25beta5|10|system,error,critical|High|dvchost=MikroTik dvc=192.168.88.36 msg=login failure for user guest from 192.168.88.17 via ssh app=ssh duser=guest outcome=failure src=192.168.88.17";
    pub const UNI_FI_CLIENT_DISCONNECTED: &str = "CEF:0|Ubiquiti|UniFi Network|9.3.33|401|WiFi Client Disconnected|2|UNIFIcategory=Monitoring UNIFIhost=Office UDM Pro msg=Apple Watch disconnected.";
    pub const VPN_LOGIN_SUCCEEDED: &str =
        "CEF:0|Fortinet|Fortigate|v7.0.12|39947|event:vpn ssl login success|2|suser=bob src=198.51.100.23 outcome=success";
    pub const HIGH_SEVERITY_ALONE: &str =
        "CEF:0|Acme|Gateway|1.0|900|Tunnel endpoint unreachable|8|dvchost=gw-01";
    pub const ZSCALER_LEEF_BLOCKED: &str = "<13>LEEF:1.0|Zscaler|NSSWeblog|5.7|Blocked|cat=Malicious Content\tsrc=192.0.2.15\tdst=203.0.113.80\tusrName=alice@example.com\taction=Blocked\turl=evil.example/payload.exe\tsev=9";
    pub const ZSCALER_LEEF_ALLOWED: &str = "LEEF:1.0|Zscaler|NSSWeblog|5.7|Allowed|cat=Business and Economy\tsrc=192.0.2.15\tdst=203.0.113.81\tusrName=alice@example.com\taction=Allowed\turl=news.example/\tsev=1";
    pub const PALO_ALTO_LEEF_DENY: &str = "LEEF:1.0|Palo Alto Networks|PAN-OS Syslog Integration|10.1|deny|cat=TRAFFIC\tdevTime=1730282400000\tsrc=203.0.113.99\tdst=192.0.2.5\tsrcPort=40000\tdstPort=22\tproto=tcp\taction=deny";
    pub const QRADAR_LEEF2: &str = "LEEF:2.0|Lancope|StealthWatch|1.0|41|^|cat=Brute Force Login^src=203.0.113.44^dst=192.0.2.80^dstPort=22^sev=8";

    /// The ones that become events.
    pub const KEPT: [&str; 14] = [
        PALO_ALTO_THREAT,
        PALO_ALTO_DENY,
        FORTI_GATE_IPS,
        FORTI_GATE_ADMIN_LOGIN_FAILED,
        CHECK_POINT_DROP,
        IMPERVA_SQL_INJECTION,
        CROWD_STRIKE_DETECTION,
        TREND_MICRO_MALWARE,
        MIKRO_TIK_LOGIN_FAILURE,
        VPN_LOGIN_SUCCEEDED,
        HIGH_SEVERITY_ALONE,
        ZSCALER_LEEF_BLOCKED,
        PALO_ALTO_LEEF_DENY,
        QRADAR_LEEF2,
    ];

    /// The ones that stay logs.
    pub const NOT_KEPT: [&str; 4] = [
        PALO_ALTO_ALLOW,
        FORTI_GATE_ACCEPT,
        UNI_FI_CLIENT_DISCONNECTED,
        ZSCALER_LEEF_ALLOWED,
    ];
}

use device_lines::*;

fn parse_line(body: &str) -> Vec<NormalizedEvent> {
    parse(&log_line_attrs(body, json!({ "host.name": "fw-01" })))
}

fn only(body: &str) -> NormalizedEvent {
    let mut events = parse_line(body);

    assert_eq!(events.len(), 1, "{body}");

    events.remove(0)
}

fn text<'a>(event: &'a NormalizedEvent, key: &str) -> Option<&'a str> {
    event.attributes.get(key).and_then(Value::as_str)
}

fn iso(event: &NormalizedEvent) -> String {
    event.time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[test]
fn a_threat_a_firewall_found_is_a_detection_finding_naming_the_device_and_what_it_did() {
    let event = only(PALO_ALTO_THREAT);

    assert_eq!(event.class_name, "Detection Finding");
    assert_eq!(event.activity_name, "Create");
    assert_eq!(event.status_name, "Blocked");
    assert_eq!(event.severity_name, "Medium");
    assert_eq!(event.vendor_name, "Palo Alto Networks");
    assert_eq!(event.product_name, "PAN-OS");
    assert_eq!(event.rule_name, "THREAT");
    assert_eq!(event.rule_id, "spyware");
    assert_eq!(event.principal_user, "corp\\alice");
    assert_eq!(event.principal_ip, "192.0.2.10");
    assert_eq!(event.target_ip, "203.0.113.50");
    assert_eq!(event.target_port, 443);
    assert_eq!(event.target_resource, "evil.example/beacon");
    assert_eq!(
        text(&event, "cef.cat"),
        Some("Cobalt Strike Beacon C2(86245)")
    );
    assert_eq!(text(&event, "cef.vendor"), Some("Palo Alto Networks"));
    assert_eq!(text(&event, SECURITY_LOG_FORMAT_ATTRIBUTE), Some("cef"));
    assert_eq!(iso(&event), "2024-10-30T10:00:00.000Z");
}

#[test]
fn a_connection_a_firewall_refused_is_a_refused_network_activity() {
    let event = only(PALO_ALTO_DENY);

    assert_eq!(event.class_name, "Network Activity");
    assert_eq!(event.activity_name, "Refuse");
    assert_eq!(event.status_name, "Blocked");
    assert_eq!(event.principal_ip, "203.0.113.99");
    assert_eq!(event.target_port, 3389);
    assert_eq!(
        event.message,
        "TRAFFIC from 203.0.113.99 to 192.0.2.5:3389 (deny)"
    );
}

#[test]
fn allowed_traffic_and_routine_messages_stay_logs_and_never_leave_the_database() {
    for line in NOT_KEPT {
        assert!(parse_line(line).is_empty(), "{line}");
        assert!(!matches_security_log_prefilter(line), "{line}");
    }
}

#[test]
fn an_ips_signature_fortigate_dropped_is_a_finding_its_signature_name_kept() {
    let event = only(FORTI_GATE_IPS);

    assert_eq!(event.class_name, "Detection Finding");
    assert_eq!(event.status_name, "Blocked");
    assert_eq!(
        text(&event, "cef.cs4"),
        Some("Apache.Log4j.Error.Log.Remote.Code.Execution")
    );
}

#[test]
fn an_administrators_failed_sign_in_is_a_failed_authentication_not_a_refused_connection() {
    let event = only(FORTI_GATE_ADMIN_LOGIN_FAILED);

    assert_eq!(event.class_name, "Authentication");
    assert_eq!(event.status_name, "Failure");
    assert_eq!(event.principal_user, "admin");
    assert_eq!(event.principal_ip, "203.0.113.7");
    assert_eq!(event.severity_name, "High");
    assert_eq!(event.rule_name, "");
}

#[test]
fn a_vpn_sign_in_that_worked_is_a_successful_authentication() {
    let event = only(VPN_LOGIN_SUCCEEDED);

    assert_eq!(event.class_name, "Authentication");
    assert_eq!(event.status_name, "Success");
    assert_eq!(event.severity_name, "Low");
    assert_eq!(event.principal_user, "bob");
    assert_eq!(
        event.message,
        "Sign-in for bob from 198.51.100.23 on Fortigate"
    );
}

#[test]
fn a_routers_failed_sign_in_told_only_in_its_message_is_read_as_one() {
    let event = only(MIKRO_TIK_LOGIN_FAILURE);

    assert_eq!(event.class_name, "Authentication");
    assert_eq!(event.status_name, "Failure");
    assert_eq!(event.principal_user, "guest");
    assert_eq!(event.principal_ip, "192.168.88.17");
    assert_eq!(event.target_host, "MikroTik");
}

#[test]
fn a_check_point_drop_its_products_name_and_all() {
    let event = only(CHECK_POINT_DROP);

    assert_eq!(event.vendor_name, "Check Point");
    assert_eq!(event.product_name, "VPN-1 & FireWall-1");
    assert_eq!(event.severity_name, "Medium");
}

#[test]
fn a_wafs_blocked_attack_keeps_its_request_and_the_products_own_id() {
    let event = only(IMPERVA_SQL_INJECTION);

    assert_eq!(event.target_resource, "/item?id=1' or 1=1");
    assert_eq!(event.event_uid, "cef:Imperva Inc.:SecureSphere:7718");
    assert_eq!(event.severity_name, "High");
}

#[test]
fn an_edrs_detection_at_medium_is_a_finding_about_the_user_and_host_it_names() {
    let event = only(CROWD_STRIKE_DETECTION);

    assert_eq!(event.class_name, "Detection Finding");
    assert_eq!(event.target_user, "alice");
    assert_eq!(event.target_resource, "powershell.exe");
}

#[test]
fn antivirus_deleting_a_file_is_something_it_blocked() {
    let event = only(TREND_MICRO_MALWARE);

    assert_eq!(event.status_name, "Blocked");
    assert_eq!(event.target_host, "web-02");
    assert_eq!(event.target_resource, "Eicar.exe");
}

#[test]
fn a_record_the_product_rates_high_is_an_event_even_with_nothing_else_to_go_on() {
    let event = only(HIGH_SEVERITY_ALONE);

    assert_eq!(event.class_name, "Detection Finding");
    assert_eq!(event.severity_name, "High");
}

#[test]
fn a_high_rating_with_a_space_around_it_in_the_header_is_not_read_as_one() {
    assert!(
        parse_line("CEF:0|Acme|Gateway|1.0|900|Tunnel endpoint unreachable| 8 |dvchost=gw-01")
            .is_empty()
    );
}

#[test]
fn zscalers_blocked_download_is_a_critical_finding_about_the_user() {
    let event = only(ZSCALER_LEEF_BLOCKED);

    assert_eq!(event.class_name, "Detection Finding");
    assert_eq!(event.status_name, "Blocked");
    assert_eq!(event.severity_name, "Critical");
    assert_eq!(event.vendor_name, "Zscaler");
    assert_eq!(event.product_name, "NSSWeblog");
    assert_eq!(event.principal_user, "alice@example.com");
    assert_eq!(event.principal_ip, "192.0.2.15");
    assert_eq!(event.target_resource, "evil.example/payload.exe");
    assert_eq!(text(&event, SECURITY_LOG_FORMAT_ATTRIBUTE), Some("leef"));
    assert_eq!(text(&event, "leef.action"), Some("Blocked"));
}

#[test]
fn palo_altos_denied_connection_in_leef_its_time_from_dev_time() {
    let event = only(PALO_ALTO_LEEF_DENY);

    assert_eq!(event.class_name, "Network Activity");
    assert_eq!(event.target_port, 22);
    assert_eq!(iso(&event), "2024-10-30T10:00:00.000Z");
}

#[test]
fn a_leef_2_record_separated_by_its_own_character() {
    let event = only(QRADAR_LEEF2);

    assert_eq!(event.class_name, "Detection Finding");
    assert_eq!(event.severity_name, "High");
    assert_eq!(event.principal_ip, "203.0.113.44");
    assert_eq!(event.target_port, 22);
}

#[test]
fn a_product_severity_reads_as_ocsfs() {
    for (severity, expected) in [
        ("0", OcsfSeverity::Informational),
        ("1", OcsfSeverity::Low),
        ("3", OcsfSeverity::Low),
        ("4", OcsfSeverity::Medium),
        ("6", OcsfSeverity::Medium),
        ("7", OcsfSeverity::High),
        ("8", OcsfSeverity::High),
        ("9", OcsfSeverity::Critical),
        ("10", OcsfSeverity::Critical),
        ("Low", OcsfSeverity::Low),
        ("MEDIUM", OcsfSeverity::Medium),
        ("High", OcsfSeverity::High),
        ("Very-High", OcsfSeverity::Critical),
        (" very high ", OcsfSeverity::Critical),
        ("11", OcsfSeverity::Unknown),
        ("", OcsfSeverity::Unknown),
        ("urgent", OcsfSeverity::Unknown),
        ("1.5", OcsfSeverity::Unknown),
    ] {
        assert_eq!(read_device_severity(severity), expected, "{severity:?}");
    }
}

#[test]
fn an_action_reads_as_a_status() {
    for (action, status) in [
        ("block", "Blocked"),
        ("reset-both", "Blocked"),
        ("Prevent", "Blocked"),
        ("quarantined", "Blocked"),
        ("alert", "Detected"),
        ("Detected", "Detected"),
        ("allow", "Allowed"),
        ("accepted", "Allowed"),
        ("login", "Login"),
        ("", ""),
    ] {
        assert_eq!(read_action_status(action), status, "{action:?}");
    }
}

#[test]
fn a_devices_own_date_with_no_time_zone_leaves_the_logs_time() {
    let event =
        only("CEF:0|Acme|Gateway|1.0|1|Port scan|5|rt=Oct 30 2026 10:00:00 src=203.0.113.9");

    assert_eq!(event.time, log_time());
}

#[test]
fn an_iso_8601_time_is_the_events() {
    let event =
        only("CEF:0|Acme|Gateway|1.0|1|Port scan|5|rt=2026-10-30T09:59:58Z src=203.0.113.9");

    assert_eq!(iso(&event), "2026-10-30T09:59:58.000Z");
}

#[test]
fn loopback_is_never_an_entity() {
    let event = only("CEF:0|Acme|Gateway|1.0|1|Port scan|5|src=127.0.0.1 dst=192.0.2.1");

    assert_eq!(event.principal_ip, "");
}

#[test]
fn every_kept_line_passes_the_prefilter_and_becomes_one_event() {
    for line in KEPT {
        assert!(matches_security_log_prefilter(line), "{line}");

        let events = parse_security_log_line(&log_line(line));

        assert_eq!(events.len(), 1, "{line}");
        assert!(["cef", "leef"]
            .contains(&text(&events[0], SECURITY_LOG_FORMAT_ATTRIBUTE).unwrap_or("")));
    }
}

#[test]
fn a_wafs_cef_record_of_an_attack_is_one_event() {
    assert_eq!(
        parse_security_log_line(&log_line(IMPERVA_SQL_INJECTION)).len(),
        1
    );
}

#[test]
fn its_words_are_lowercase_and_hold_every_marker_and_action_the_rules_read() {
    let words = security_device_prefilter_words();

    for word in &words {
        assert_eq!(*word, word.to_lowercase());
    }

    assert!(words.len() < 255);

    for word in SIGN_IN_MARKERS
        .iter()
        .chain(THREAT_MARKERS.iter())
        .chain(BLOCK_ACTIONS.iter())
        .chain(DETECT_ACTIONS.iter())
    {
        assert!(words.iter().any(|candidate| candidate == word), "{word}");
    }
}

#[test]
fn long_lines_take_time_in_line_with_them() {
    let length = 400_000;
    let shapes = [
        format!("CEF:0|a|b|c|d|{}|5|", "attack ".repeat(length / 7)),
        format!("CEF:0|a|b|c|d|e|5|act={}", "block ".repeat(length / 6)),
        format!("CEF:0|a|b|c|d|e|5|{}", "k=v ".repeat(length / 4)),
        format!("CEF:0|a|b|c|d|e|5|msg={}", "log in ".repeat(length / 7)),
        format!("LEEF:2.0|a|b|c|d|^|{}", "k=v^".repeat(length / 4)),
    ];

    for line in shapes {
        let started = Instant::now();
        parse(&log_line(&line));
        assert!(started.elapsed().as_millis() < 2000);
    }
}
