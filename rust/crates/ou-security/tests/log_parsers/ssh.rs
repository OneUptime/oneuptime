//! `SshLogParser.test.ts` and `SshScrubbedAddress.test.ts`: OpenSSH's sign-in lines become
//! OCSF Authentication events, and one whose address a scrub rule hid is still one.

use ou_security::log_parsers::scrubbed::{
    read_hidden_address, ScrubbedAddress, ScrubbedAddressKind, ScrubbedAddressPlace,
    ScrubbedAddressRole,
};
use ou_security::log_parsers::ssh::{
    parse, read_ssh_sign_in, SshOutcome, SshSignIn, SSH_AUTHENTICATION_METHODS,
};
use ou_security::log_parsers::{
    parse_security_log_line, SECURITY_LOG_FORMAT_ATTRIBUTE, SECURITY_LOG_ID_ATTRIBUTE,
    SECURITY_LOG_SOURCE_ATTRIBUTE,
};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{json, Value};

use super::common::{
    log_line, log_line_attrs, log_line_with, log_time, ssh_lines, IPV4_ADDRESS_MASK,
    IPV6_ADDRESS_MASK, KEYED_TOKEN, LEGACY_TOKEN, NOT_SSH_SIGN_INS,
};

fn attribute<'a>(event: &'a NormalizedEvent, key: &str) -> Option<&'a str> {
    event.attributes.get(key).and_then(Value::as_str)
}

fn sign_in(
    outcome: SshOutcome,
    method: &str,
    user: &str,
    is_invalid_user: bool,
    ip: &str,
    port: i32,
) -> SshSignIn {
    SshSignIn {
        outcome,
        method: method.to_owned(),
        user: user.to_owned(),
        is_invalid_user,
        ip: ip.to_owned(),
        scrubbed: None,
        source: ip.to_owned(),
        port,
    }
}

#[test]
fn a_failed_password_for_an_unknown_user_behind_a_syslog_prefix() {
    assert_eq!(
        read_ssh_sign_in(ssh_lines::FAILED_PASSWORD_INVALID_USER),
        Some(sign_in(
            SshOutcome::Failure,
            "password",
            "admin",
            true,
            "203.0.113.7",
            52314
        ))
    );
}

#[test]
fn a_failed_password_for_a_real_account() {
    assert_eq!(
        read_ssh_sign_in(ssh_lines::FAILED_PASSWORD_ROOT),
        Some(sign_in(
            SshOutcome::Failure,
            "password",
            "root",
            false,
            "198.51.100.23",
            41200
        ))
    );
}

#[test]
fn a_failed_key_from_an_ipv6_address_keeps_the_address_whole() {
    let sign_in = read_ssh_sign_in(ssh_lines::FAILED_PUBLIC_KEY_IPV6);

    assert_eq!(
        sign_in.as_ref().map(|s| s.method.as_str()),
        Some("publickey")
    );
    assert_eq!(sign_in.as_ref().map(|s| s.user.as_str()), Some("git"));
    assert_eq!(sign_in.as_ref().map(|s| s.ip.as_str()), Some("2001:db8::1"));
    assert_eq!(sign_in.as_ref().map(|s| s.port), Some(2222));
}

#[test]
fn an_unknown_user_on_a_server_that_takes_only_keys() {
    assert_eq!(
        read_ssh_sign_in(ssh_lines::INVALID_USER),
        Some(sign_in(
            SshOutcome::Failure,
            "",
            "oracle",
            true,
            "203.0.113.8",
            60001
        ))
    );
}

#[test]
fn an_accepted_sign_in() {
    for (line, method, user, ip) in [
        (
            ssh_lines::ACCEPTED_PUBLIC_KEY,
            "publickey",
            "ubuntu",
            "198.51.100.4",
        ),
        (
            ssh_lines::ACCEPTED_PASSWORD,
            "password",
            "alice",
            "192.0.2.10",
        ),
        (
            ssh_lines::ACCEPTED_KEYBOARD_INTERACTIVE,
            "keyboard-interactive/pam",
            "bob",
            "192.0.2.11",
        ),
    ] {
        let sign_in = read_ssh_sign_in(line);

        assert_eq!(
            sign_in.as_ref().map(|s| s.outcome),
            Some(SshOutcome::Success),
            "{line}"
        );
        assert_eq!(sign_in.as_ref().map(|s| s.method.as_str()), Some(method));
        assert_eq!(sign_in.as_ref().map(|s| s.user.as_str()), Some(user));
        assert_eq!(sign_in.as_ref().map(|s| s.ip.as_str()), Some(ip));
    }
}

#[test]
fn the_none_method_a_scanner_tries_first() {
    assert_eq!(
        read_ssh_sign_in(ssh_lines::FAILED_NONE).map(|s| s.user),
        Some("test".to_owned())
    );
}

#[test]
fn an_account_name_that_holds_from_does_not_move_the_address() {
    let sign_in = read_ssh_sign_in(
        "Failed password for invalid user x from 192.0.2.66 port 1 from 203.0.113.7 port 22 ssh2",
    );

    assert_eq!(sign_in.as_ref().map(|s| s.ip.as_str()), Some("203.0.113.7"));
    assert_eq!(
        sign_in.as_ref().map(|s| s.user.as_str()),
        Some("x from 192.0.2.66 port 1")
    );
}

#[test]
fn lines_that_are_not_a_sign_in() {
    for line in NOT_SSH_SIGN_INS {
        assert_eq!(read_ssh_sign_in(line), None, "{line:?}");
    }
}

#[test]
fn a_line_without_a_port_still_names_the_address() {
    assert_eq!(
        read_ssh_sign_in("Invalid user guest from 203.0.113.12").map(|s| s.ip),
        Some("203.0.113.12".to_owned())
    );
}

#[test]
fn every_method_sshd_names_is_read_and_nothing_else() {
    for method in SSH_AUTHENTICATION_METHODS {
        assert_eq!(
            read_ssh_sign_in(&format!(
                "Failed {method} for root from 203.0.113.7 port 22 ssh2"
            ))
            .map(|s| s.method),
            Some(method.to_owned())
        );
    }

    assert_eq!(
        read_ssh_sign_in("Failed Password for root from 203.0.113.7 port 22 ssh2"),
        None
    );
}

#[test]
fn a_failure_is_a_low_ocsf_authentication_failure_about_the_account_and_the_address() {
    let events = parse(&log_line_attrs(
        ssh_lines::FAILED_PASSWORD_INVALID_USER,
        json!({ "host.name": "web-03" }),
    ));

    assert_eq!(events.len(), 1);

    let event = &events[0];

    assert_eq!(event.class_uid, 3002);
    assert_eq!(event.class_name, "Authentication");
    assert_eq!(event.category_uid, 3);
    assert_eq!(event.category_name, "Identity & Access Management");
    assert_eq!(event.activity_name, "Logon");
    assert_eq!(event.status_name, "Failure");
    assert_eq!(event.severity_name, "Low");
    assert_eq!(event.severity_id, 2);
    assert_eq!(event.principal_user, "admin");
    assert_eq!(event.principal_ip, "203.0.113.7");
    assert_eq!(event.target_host, "web-03");
    assert_eq!(event.vendor_name, "OpenSSH");
    assert_eq!(event.product_name, "SSH");
    assert_eq!(event.time, log_time());
    assert_eq!(
        event.message,
        "Failed SSH sign-in for unknown user admin from 203.0.113.7 on web-03"
    );
    assert_eq!(event.observables, vec!["admin", "web-03", "203.0.113.7"]);
}

#[test]
fn a_success_is_an_informational_authentication_success() {
    let events = parse(&log_line(ssh_lines::ACCEPTED_PUBLIC_KEY));

    assert_eq!(events[0].status_name, "Success");
    assert_eq!(events[0].severity_name, "Informational");
    assert_eq!(
        events[0].message,
        "SSH sign-in for ubuntu from 198.51.100.4"
    );
}

#[test]
fn every_event_says_it_came_from_the_logs_which_format_and_which_log_record() {
    let events = parse(&log_line_with(
        ssh_lines::FAILED_PASSWORD_ROOT,
        json!({}),
        "0192f1a0-0000-7000-8000-00000000abcd",
    ));
    let event = &events[0];

    assert_eq!(
        attribute(event, SECURITY_LOG_SOURCE_ATTRIBUTE),
        Some("logs")
    );
    assert_eq!(
        attribute(event, SECURITY_LOG_FORMAT_ATTRIBUTE),
        Some("ssh-sign-in")
    );
    assert_eq!(
        attribute(event, SECURITY_LOG_ID_ATTRIBUTE),
        Some("0192f1a0-0000-7000-8000-00000000abcd")
    );
    assert_eq!(event.event_uid, "log:0192f1a0-0000-7000-8000-00000000abcd");
    assert_eq!(attribute(event, "ssh.method"), Some("password"));
    assert_eq!(attribute(event, "ssh.invalid_user"), Some("false"));
    assert_eq!(attribute(event, "source.port"), Some("41200"));
}

#[test]
fn the_host_comes_from_whichever_attribute_the_shipper_used() {
    for key in ["host.name", "hostname", "syslog.hostname", "_HOSTNAME"] {
        let events = parse(&log_line_attrs(
            ssh_lines::FAILED_PASSWORD_ROOT,
            json!({ key: "db-01" }),
        ));

        assert_eq!(events[0].target_host, "db-01", "{key}");
    }
}

#[test]
fn a_line_that_is_not_a_sign_in_is_no_event() {
    for line in NOT_SSH_SIGN_INS {
        assert!(parse(&log_line(line)).is_empty(), "{line:?}");
    }
}

// ---------------------------------------------------------------------------
// SshScrubbedAddress.test.ts
// ---------------------------------------------------------------------------

fn only_event(body: &str) -> NormalizedEvent {
    let mut events = parse(&log_line(body));

    assert_eq!(events.len(), 1, "{body}");

    events.remove(0)
}

fn hidden_of(
    event: &NormalizedEvent,
) -> Option<(ScrubbedAddressKind, String, Option<ScrubbedAddressPlace>)> {
    read_hidden_address(
        &event.principal_ip,
        &event.attributes,
        ScrubbedAddressRole::Principal,
    )
    .map(|hidden| (hidden.kind, hidden.value, hidden.place))
}

#[test]
fn a_failed_password_whose_address_a_rule_hid_is_an_event_with_no_address_that_says_so() {
    for (scrubbed, kind) in [
        ("[REDACTED]", ScrubbedAddressKind::Redacted),
        (IPV4_ADDRESS_MASK, ScrubbedAddressKind::Masked),
        (IPV6_ADDRESS_MASK, ScrubbedAddressKind::Masked),
        (KEYED_TOKEN, ScrubbedAddressKind::Hashed),
        (LEGACY_TOKEN, ScrubbedAddressKind::Hashed),
    ] {
        let event = only_event(&format!(
            "Nov 20 10:00:00 bastion sshd[4242]: Failed password for root from {scrubbed} port 52314 ssh2"
        ));

        assert_eq!(event.principal_ip, "", "{scrubbed}");
        assert_eq!(
            hidden_of(&event),
            Some((
                kind,
                scrubbed.to_owned(),
                Some(ScrubbedAddressPlace::LogBody)
            ))
        );
        assert_eq!(event.class_name, "Authentication");
        assert_eq!(event.status_name, "Failure");
        assert_eq!(event.severity_name, "Low");
        assert_eq!(event.principal_user, "root");
        assert_eq!(event.observables, vec!["root"]);
        assert_eq!(attribute(&event, "source.port"), Some("52314"));
        assert_eq!(
            attribute(&event, SECURITY_LOG_FORMAT_ATTRIBUTE),
            Some("ssh-sign-in")
        );
        assert_eq!(
            event.message,
            format!("Failed SSH sign-in for root from {scrubbed}")
        );
    }
}

#[test]
fn an_unknown_user_a_key_and_a_sign_in_that_worked_say_so_too() {
    let invalid_user = only_event("Invalid user admin from [REDACTED] port 40022");

    assert_eq!(invalid_user.principal_ip, "");
    assert_eq!(
        hidden_of(&invalid_user),
        Some((
            ScrubbedAddressKind::Redacted,
            "[REDACTED]".to_owned(),
            Some(ScrubbedAddressPlace::LogBody)
        ))
    );
    assert_eq!(invalid_user.principal_user, "admin");
    assert_eq!(
        invalid_user.message,
        "Failed SSH sign-in for unknown user admin from [REDACTED]"
    );

    let invalid_password = only_event(&format!(
        "Failed password for invalid user oracle from {KEYED_TOKEN} port 60001 ssh2"
    ));
    assert_eq!(invalid_password.principal_user, "oracle");
    assert_eq!(
        attribute(&invalid_password, "ssh.invalid_user"),
        Some("true")
    );
    assert_eq!(
        hidden_of(&invalid_password).map(|h| h.0),
        Some(ScrubbedAddressKind::Hashed)
    );

    let key = only_event(&format!(
        "Failed publickey for git from {IPV6_ADDRESS_MASK} port 22 ssh2: RSA SHA256:abc"
    ));
    assert_eq!(attribute(&key, "ssh.method"), Some("publickey"));
    assert_eq!(
        hidden_of(&key).map(|h| h.0),
        Some(ScrubbedAddressKind::Masked)
    );

    let accepted = only_event(
        "Accepted publickey for ubuntu from [REDACTED] port 51234 ssh2: ED25519 SHA256:xyz",
    );
    assert_eq!(accepted.status_name, "Success");
    assert_eq!(accepted.severity_name, "Informational");
    assert_eq!(accepted.message, "SSH sign-in for ubuntu from [REDACTED]");
    assert_eq!(
        hidden_of(&accepted).map(|h| h.1),
        Some("[REDACTED]".to_owned())
    );
}

#[test]
fn is_read_as_a_sign_in_its_user_and_port_as_before() {
    assert_eq!(
        read_ssh_sign_in("Failed password for root from [REDACTED] port 52314 ssh2"),
        Some(SshSignIn {
            outcome: SshOutcome::Failure,
            method: "password".to_owned(),
            user: "root".to_owned(),
            is_invalid_user: false,
            ip: String::new(),
            scrubbed: Some(ScrubbedAddress {
                kind: ScrubbedAddressKind::Redacted,
                value: "[REDACTED]".to_owned()
            }),
            source: "[REDACTED]".to_owned(),
            port: 52314,
        })
    );
}

#[test]
fn is_one_event_of_the_log_scan_through_the_parser_it_reads_every_line_with() {
    let events = parse_security_log_line(&log_line(
        "Failed password for root from [REDACTED] port 52314 ssh2",
    ));

    assert_eq!(events.len(), 1);
    assert_eq!(events[0].principal_user, "root");
    assert!(hidden_of(&events[0]).is_some());
}

#[test]
fn an_address_is_still_named_and_nothing_is_said_hidden() {
    let event = only_event("Failed password for root from 203.0.113.7 port 52314 ssh2");

    assert_eq!(event.principal_ip, "203.0.113.7");
    assert_eq!(hidden_of(&event), None);
    assert_eq!(
        event.message,
        "Failed SSH sign-in for root from 203.0.113.7"
    );
}

#[test]
fn a_word_that_is_neither_an_address_nor_what_a_rule_leaves_is_no_sign_in_line() {
    for line in [
        "Failed password for root from host.example port 52314 ssh2",
        "Failed password for root from [Redacted] port 52314 ssh2",
        "Failed password for root from unknown port 52314 ssh2",
        "Failed password for root from  port 52314 ssh2",
    ] {
        assert!(parse(&log_line(line)).is_empty(), "{line}");
    }
}

#[test]
fn a_user_name_holding_a_hidden_looking_from_is_still_read_up_to_the_last_from() {
    let sign_in = read_ssh_sign_in(
        "Failed password for invalid user a from [REDACTED] b from [REDACTED] port 22 ssh2",
    );

    assert_eq!(
        sign_in.as_ref().map(|s| s.user.as_str()),
        Some("a from [REDACTED] b")
    );
    assert_eq!(
        sign_in.and_then(|s| s.scrubbed).map(|s| s.value),
        Some("[REDACTED]".to_owned())
    );
}

#[test]
fn the_rules_that_count_per_address_find_no_address_and_the_one_per_account_its_user() {
    // Brute force and spraying group by the address the event does not name; repeated
    // failed sign-ins by the user it does.
    let event = only_event("Failed password for root from [REDACTED] port 52314 ssh2");

    assert_eq!(event.principal_ip, "");
    assert_eq!(event.principal_user, "root");
}
