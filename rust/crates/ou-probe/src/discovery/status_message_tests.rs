//! The line under a network scan: its sentences, what gives way when it is full, and what a running
//! sweep says of itself.

use super::*;
use crate::discovery::status_message::{format_duration, naming_note, NoteForm};
use crate::test_support::{held, write_script, BoxError, SnmpAgent};
use serde_json::json;
use std::collections::HashSet;

const RAISE_TIME: &str =
    "raise PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS on the probe to allow longer";
const RAISE_HOSTS: &str = "raise PROBE_DISCOVERY_NETBIOS_MAX_HOSTS on the probe to ask more";

/// A pass over `hosts` that asked for all of them and named none.
fn lookups_of(hosts: usize) -> ReverseDnsOutcome {
    ReverseDnsOutcome {
        address_count: hosts,
        is_reverse_dns_available: true,
        total_budget_ms: 60_000,
        ..ReverseDnsOutcome::default()
    }
}

/// The same over NetBIOS, with room for the 2,000 hosts a probe asks unless told otherwise.
fn questions_to(hosts: usize) -> NetbiosOutcome {
    NetbiosOutcome {
        candidate_address_count: hosts,
        eligible_address_count: hosts,
        queried_address_count: hosts,
        max_hosts: 2_000,
        total_budget_ms: 30_000,
        ..NetbiosOutcome::default()
    }
}

fn named_by(outcome: impl Into<Lookups>) -> SubnetScanResult {
    let mut result = SubnetScanResult::default();
    match outcome.into() {
        Lookups::ReverseDns(outcome) => result.reverse_dns_outcome = Some(outcome),
        Lookups::Netbios(outcome) => result.netbios_outcome = Some(outcome),
    }
    result
}

enum Lookups {
    ReverseDns(ReverseDnsOutcome),
    Netbios(NetbiosOutcome),
}

impl From<ReverseDnsOutcome> for Lookups {
    fn from(outcome: ReverseDnsOutcome) -> Self {
        Self::ReverseDns(outcome)
    }
}

impl From<NetbiosOutcome> for Lookups {
    fn from(outcome: NetbiosOutcome) -> Self {
        Self::Netbios(outcome)
    }
}

/// Checks both lengths of what is said of the names after these lookups.
#[track_caller]
fn said(outcome: impl Into<Lookups>, full: &[&str], short: &[&str]) {
    let result = named_by(outcome);
    assert_eq!(naming_note(&result, NoteForm::Full), full);
    assert_eq!(naming_note(&result, NoteForm::Short), short);
}

fn sets(names: &[&str]) -> Vec<DiscoverySnmpConfig> {
    (1..)
        .zip(names)
        .map(|(id, name)| DiscoverySnmpConfig {
            id: format!("set-{id}"),
            label: (*name).to_string(),
            version: SnmpVersion::V2c,
            community: "a-secret".to_string(),
            port: 161,
            v3_auth: None,
        })
        .collect()
}

/// `count` hosts that answered SNMP.
fn switches(count: usize) -> Vec<DiscoveredHost> {
    let mut host = DiscoveredHost::ping_only("10.0.0.1".to_string());
    host.snmp_reachable = true;
    vec![host; count]
}

#[test]
fn a_time_limit_reads_as_a_person_says_it() {
    let read = [
        (0, None),
        (1, Some("1ms")),
        (999, Some("999ms")),
        (1_000, Some("1s")),
        (1_499, Some("1s")),
        (59_499, Some("59s")),
        (59_500, Some("1m")),
        (66_000, Some("1m 6s")),
        (275_000, Some("4m 35s")),
        (600_000, Some("10m")),
    ];
    for (ms, said) in read {
        assert_eq!(format_duration(ms).as_deref(), said, "{ms}");
    }
}

#[test]
fn lookups_that_were_all_answered_need_no_word() {
    said(lookups_of(0), &[], &[]);
    said(lookups_of(4_096), &[], &[]);
    said(questions_to(0), &[], &[]);
    said(questions_to(1_500), &[], &[]);
    let nobody = ReverseDnsOutcome {
        is_reverse_dns_available: false,
        is_time_budget_exhausted: true,
        ..lookups_of(0)
    };
    said(nobody, &[], &[]);
    let nobody = NetbiosOutcome {
        is_host_cap_reached: true,
        failure_reason: Some("EACCES".to_string()),
        ..questions_to(0)
    };
    said(nobody, &[], &[]);
    // A host with a public address is not asked over NetBIOS, which is meant to be so.
    let public = NetbiosOutcome {
        eligible_address_count: 3,
        queried_address_count: 3,
        ..questions_to(12)
    };
    said(public, &[], &[]);
}

#[test]
fn reverse_dns_out_of_time_says_how_many_hosts_it_missed_and_what_to_raise() {
    let late = |hosts, named, missed, ms| ReverseDnsOutcome {
        named_address_count: named,
        not_looked_up_count: missed,
        is_time_budget_exhausted: true,
        total_budget_ms: ms,
        ..lookups_of(hosts)
    };
    said(
        late(4_000, 900, 2_100, 275_000),
        &[&format!("Reverse DNS named 900 of 4,000 hosts before its 4m 35s time limit; 2,100 were never looked up ({RAISE_TIME}).")],
        &["Reverse DNS hit its 4m 35s limit; 2,100 of 4,000 hosts not looked up."],
    );
    said(
        late(1, 0, 1, 60_000),
        &[&format!("Reverse DNS named 0 of 1 host before its 1m time limit; 1 was never looked up ({RAISE_TIME}).")],
        &["Reverse DNS hit its 1m limit; 1 of 1 host not looked up."],
    );
    said(
        late(12, 9, 0, 0),
        &[&format!(
            "Reverse DNS named 9 of 12 hosts before its time limit ({RAISE_TIME})."
        )],
        &["Reverse DNS hit its time limit after naming 9 of 12 hosts."],
    );
    // The longest time that can be set cannot be raised.
    said(
        late(12, 9, 0, 1_199_999),
        &[&format!(
            "Reverse DNS named 9 of 12 hosts before its 20m time limit ({RAISE_TIME})."
        )],
        &["Reverse DNS hit its 20m limit after naming 9 of 12 hosts."],
    );
    said(
        late(12, 9, 2, 1_200_000),
        &["Reverse DNS named 9 of 12 hosts before its 20m time limit; 2 were never looked up."],
        &["Reverse DNS hit its 20m limit; 2 of 12 hosts not looked up."],
    );
}

#[test]
fn dns_that_never_answers_is_named_with_the_hosts_it_leaves_without_a_name() {
    let without = |hosts, named, reason: Option<&str>| ReverseDnsOutcome {
        named_address_count: named,
        not_looked_up_count: 5,
        is_reverse_dns_available: false,
        is_time_budget_exhausted: true,
        failure_reason: reason.map(str::to_string),
        ..lookups_of(hosts)
    };
    let check =
        " - check the probe's DNS resolver and the reverse DNS zone for this range.".to_string();
    said(
        without(4_096, 0, Some("Connection refused")),
        &[&format!("Reverse DNS lookups from this probe got no answers (Connection refused), so none of the 4,096 hosts got a reverse DNS name{check}")],
        &["Reverse DNS got no answers (Connection refused)."],
    );
    said(
        without(1, 0, None),
        &[&format!("Reverse DNS lookups from this probe got no answers, so the one host got no reverse DNS name{check}")],
        &["Reverse DNS got no answers."],
    );
    // A name that is there although no server answered came from the probe's own file.
    said(
        without(12, 3, Some(" It did not answer in time. ")),
        &[&format!("Reverse DNS lookups from this probe got no answers (It did not answer in time), so only the 3 of 12 hosts listed in the probe's hosts file got a reverse DNS name{check}")],
        &["Reverse DNS got no answers (It did not answer in time)."],
    );
    let long = "x".repeat(81);
    let (full, short) = (format!("({}…)", "x".repeat(79)), "x".repeat(39));
    for (reason, full, short) in [
        ("...", "(...)", "(...)"),
        (&long, &full, &format!("({short}…)")),
    ] {
        let result = named_by(without(12, 0, Some(reason)));
        let note = naming_note(&result, NoteForm::Full);
        assert!(
            note[0].contains(&format!("no answers {full}, so")),
            "{note:?}"
        );
        let note = naming_note(&result, NoteForm::Short);
        assert_eq!(note, [format!("Reverse DNS got no answers {short}.")]);
    }
}

#[test]
fn lookups_that_failed_say_where_the_reason_is() {
    let failed = |hosts, named, failed| ReverseDnsOutcome {
        named_address_count: named,
        failed_address_count: failed,
        ..lookups_of(hosts)
    };
    let hover = "; hover the (i) beside an unnamed host for the reason, and rescan to try again."
        .to_string();
    for (outcome, which) in [
        (failed(12, 4, 8), "8 of 12 hosts"),
        (failed(12, 0, 12), "all 12 hosts"),
        (failed(1, 0, 1), "the one host"),
        (failed(15_360, 0, 1_024), "1,024 of 15,360 hosts"),
        // A host that has a name is not one whose lookup failed.
        (failed(12, 4, 12), "8 of 12 hosts"),
    ] {
        said(
            outcome,
            &[&format!("Reverse DNS lookups failed for {which}{hover}")],
            &[&format!("Reverse DNS failed for {which}; rescan to retry.")],
        );
    }
    said(failed(12, 12, 3), &[], &[]);

    // Both are said of a pass that also ran out of time, and neither when DNS never answered.
    let both = ReverseDnsOutcome {
        not_looked_up_count: 2_100,
        is_time_budget_exhausted: true,
        total_budget_ms: 1_200_000,
        ..failed(4_000, 900, 3)
    };
    said(
        both.clone(),
        &[
            "Reverse DNS named 900 of 4,000 hosts before its 20m time limit; 2,100 were never looked up.",
            &format!("Reverse DNS lookups failed for 3 of 4,000 hosts{hover}"),
        ],
        &[
            "Reverse DNS hit its 20m limit; 2,100 of 4,000 hosts not looked up.",
            "Reverse DNS failed for 3 of 4,000 hosts; rescan to retry.",
        ],
    );
    let unusable = ReverseDnsOutcome {
        is_reverse_dns_available: false,
        ..both
    };
    said(
        unusable,
        &["Reverse DNS lookups from this probe got no answers, so only the 900 of 4,000 hosts listed in the probe's hosts file got a reverse DNS name - check the probe's DNS resolver and the reverse DNS zone for this range."],
        &["Reverse DNS got no answers."],
    );
}

#[test]
fn netbios_says_how_many_hosts_its_limits_left_out() {
    let capped = |hosts, max| NetbiosOutcome {
        queried_address_count: max,
        is_host_cap_reached: true,
        max_hosts: max,
        ..questions_to(hosts)
    };
    said(
        capped(3_500, 2_000),
        &[&format!(
            "NetBIOS lookups are capped at 2,000 hosts per scan, so 1,500 hosts were not asked ({RAISE_HOSTS})."
        )],
        &["NetBIOS skipped 1,500 hosts over its 2,000-host cap."],
    );
    said(
        capped(2_001, 2_000),
        &[&format!(
            "NetBIOS lookups are capped at 2,000 hosts per scan, so 1 host was not asked ({RAISE_HOSTS})."
        )],
        &["NetBIOS skipped 1 host over its 2,000-host cap."],
    );
    // As many as a probe can be told to ask.
    said(
        capped(4_100, 4_000),
        &["NetBIOS lookups are capped at 4,000 hosts per scan, so 100 hosts were not asked."],
        &["NetBIOS skipped 100 hosts over its 4,000-host cap."],
    );

    let late = |hosts, asked, named, ms| NetbiosOutcome {
        queried_address_count: asked,
        named_address_count: named,
        is_time_budget_exhausted: true,
        total_budget_ms: ms,
        ..questions_to(hosts)
    };
    said(
        late(1_500, 1_100, 40, 54_000),
        &["NetBIOS named 40 of 1,500 hosts before its 54s time limit; 400 were never queried."],
        &["NetBIOS hit its 54s limit; 400 of 1,500 hosts not queried."],
    );
    said(
        late(1_500, 1_499, 40, 54_000),
        &["NetBIOS named 40 of 1,500 hosts before its 54s time limit; 1 was never queried."],
        &["NetBIOS hit its 54s limit; 1 of 1,500 hosts not queried."],
    );
    said(
        late(1_500, 1_500, 40, 54_000),
        &["NetBIOS named 40 of 1,500 hosts before its 54s time limit."],
        &["NetBIOS hit its 54s limit after naming 40 of 1,500 hosts."],
    );
    // Without a figure the short sentence would be the longer one.
    let unknown = ["NetBIOS named 0 of 1,500 hosts before its time limit."];
    said(late(1_500, 1_500, 0, 0), &unknown, &unknown);

    // Both limits: the time ran out for the hosts below the cap.
    let both = NetbiosOutcome {
        is_host_cap_reached: true,
        ..late(3_500, 1_700, 40, 120_000)
    };
    said(
        both,
        &[
            &format!("NetBIOS lookups are capped at 2,000 hosts per scan, so 1,500 hosts were not asked ({RAISE_HOSTS})."),
            "NetBIOS named 40 of 2,000 hosts before its 2m time limit; 300 were never queried.",
        ],
        &[
            "NetBIOS skipped 1,500 hosts over its 2,000-host cap.",
            "NetBIOS hit its 2m limit; 300 of 2,000 hosts not queried.",
        ],
    );
}

#[test]
fn a_netbios_socket_that_fails_is_the_reason_and_not_the_time() {
    let failed = |asked, named| NetbiosOutcome {
        queried_address_count: asked,
        named_address_count: named,
        is_time_budget_exhausted: true,
        failure_reason: Some("The UDP socket did not bind in time.".to_string()),
        ..questions_to(1_500)
    };
    let short = ["NetBIOS socket failed (The UDP socket did not bind in time)."];
    for (outcome, full) in [
        (failed(0, 0), "NetBIOS lookups did not run because the probe's UDP socket failed (The UDP socket did not bind in time)."),
        (failed(700, 0), "NetBIOS lookups stopped because the probe's UDP socket failed (The UDP socket did not bind in time)."),
        (failed(700, 12), "NetBIOS lookups stopped because the probe's UDP socket failed (The UDP socket did not bind in time) after naming 12 hosts."),
        (failed(700, 1), "NetBIOS lookups stopped because the probe's UDP socket failed (The UDP socket did not bind in time) after naming 1 host."),
    ] {
        said(outcome, &[full], &short);
    }
}

#[test]
fn a_global_probe_says_that_it_asks_nobody_over_netbios() {
    let mut result = SubnetScanResult {
        is_netbios_lookup_skipped_on_global_probe: true,
        ..named_by(ReverseDnsOutcome {
            failed_address_count: 2,
            ..lookups_of(2)
        })
    };
    assert_eq!(
        naming_note(&result, NoteForm::Full),
        [
            "Reverse DNS lookups failed for all 2 hosts; hover the (i) beside an unnamed host for the reason, and rescan to try again.",
            "NetBIOS names were not looked up: this is a global probe, and global probes never send NetBIOS queries.",
        ]
    );
    assert_eq!(
        naming_note(&result, NoteForm::Short),
        [
            "Reverse DNS failed for all 2 hosts; rescan to retry.",
            "NetBIOS skipped: this is a global probe.",
        ]
    );
    // Lookups that ran are told by what came of them.
    result.netbios_outcome = Some(questions_to(2));
    assert_eq!(naming_note(&result, NoteForm::Full).len(), 1);
}

#[test]
fn a_finished_scan_says_what_answered_and_what_to_check() {
    let sweep = |hosts, alive, answered| SubnetScanResult {
        discovered_hosts: switches(answered),
        scanned_host_count: hosts,
        scanned_ports: vec![161],
        responded_to_ping_count: alive,
        ..SubnetScanResult::default()
    };
    let ping = |hosts, alive| SubnetScanResult {
        is_icmp_only_sweep: true,
        ..sweep(hosts, Some(alive), 0)
    };
    let checks = "Nothing answered SNMP on port 161. Check that this probe can reach the range, that UDP/161 is permitted to it, and that the devices' SNMP ACL allows the probe's IP address.";
    let filtered = SubnetScanResult {
        icmp_filtered_fallback_host_count: 4_094,
        ..sweep(4_094, Some(0), 7)
    };
    let refused = |error: &str| SubnetScanResult {
        snmp_error_host_count: 3,
        most_common_snmp_error: Some(error.to_string()),
        ..sweep(254, Some(12), 0)
    };
    let ports = SubnetScanResult {
        scanned_ports: vec![161, 1161],
        ..sweep(254, Some(12), 0)
    };
    let no_ports = SubnetScanResult {
        scanned_ports: Vec::new(),
        ..sweep(254, Some(12), 0)
    };
    let nobody = "Nothing answered ICMP ping. Check that this probe can reach the range and that ICMP echo is permitted to it. Hosts that drop ping - Windows hosts do by default, and management VLANs often do - cannot be found by an ICMP-only scan; switch the scan to SNMP if you expect managed devices.";
    let cases = [
        (sweep(15_360, Some(4_000), 1_200), "Swept 15,360 hosts: 4,000 answered ICMP ping, 1,200 answered SNMP.".to_string()),
        (sweep(1, Some(1), 1), "Swept 1 host: 1 answered ICMP ping, 1 answered SNMP.".to_string()),
        (sweep(254, None, 3), "Swept 254 hosts via SNMP (ICMP pre-sweep unavailable on this probe): 3 answered SNMP.".to_string()),
        (filtered, "Swept 4,094 hosts: 0 answered ICMP ping, 7 answered SNMP. No host answered SNMP among those that replied to ICMP, so all 4,094 ICMP-silent hosts were probed over SNMP as well (ICMP is likely filtered on this network).".to_string()),
        (refused("Authentication failure"), "Swept 254 hosts: 12 answered ICMP ping, 0 answered SNMP. 3 hosts replied with an SNMP error rather than silence; most common: Authentication failure.".to_string()),
        (refused("Not in time window…"), "Swept 254 hosts: 12 answered ICMP ping, 0 answered SNMP. 3 hosts replied with an SNMP error rather than silence; most common: Not in time window…".to_string()),
        (sweep(254, Some(12), 0), format!("Swept 254 hosts: 12 answered ICMP ping, 0 answered SNMP. {checks}")),
        (no_ports, format!("Swept 254 hosts: 12 answered ICMP ping, 0 answered SNMP. {checks}")),
        (ports, format!("Swept 254 hosts: 12 answered ICMP ping, 0 answered SNMP. {}", checks.replace("port 161", "ports 161, 1161").replace("UDP/161", "UDP/161, 1161"))),
        (ping(254, 12), "Swept 254 hosts with ICMP ping only (Scan method is ICMP, so no SNMP): 12 answered ping.".to_string()),
        (ping(254, 0), format!("Swept 254 hosts with ICMP ping only (Scan method is ICMP, so no SNMP): 0 answered ping. {nobody}")),
        (SubnetScanResult { is_icmp_sweep_incomplete: true, ..ping(4_096, 12) }, "This ping sweep stopped early - the probe could not keep sending ICMP echo requests, so an unknown part of the range was never checked. The hosts reported are the ones confirmed before it stopped. Swept 4,096 hosts with ICMP ping only (Scan method is ICMP, so no SNMP): 12 answered ping.".to_string()),
    ];
    for (result, line) in cases {
        assert_eq!(build_scan_status_message(&result, &sets(&["Core"])), line);
    }
}

#[test]
fn the_names_of_many_sets_of_credentials_leave_room_for_the_rest() {
    let answered = |by: &[(&str, usize)]| SubnetScanResult {
        discovered_hosts: switches(by.len()),
        scanned_host_count: 254,
        responded_to_ping_count: Some(12),
        responder_count_by_config_id: by.iter().map(|(id, n)| (id.to_string(), *n)).collect(),
        ..SubnetScanResult::default()
    };
    let first = |snmp| format!("Swept 254 hosts: 12 answered ICMP ping, {snmp} answered SNMP.");

    // One set needs no name.
    let one = answered(&[("set-1", 1_200)]);
    assert_eq!(build_scan_status_message(&one, &sets(&["Core"])), first(1));
    assert_eq!(
        build_scan_status_message(&one, &sets(&["Core", "Access", "Printers"])),
        format!(
            "{} Answered by credentials: Core on 1,200. No host answered: Access, Printers.",
            first(1)
        )
    );

    // A name of 40 characters is whole, a longer one is cut to that.
    let whole = "n".repeat(40);
    let longer = "n".repeat(41);
    assert_eq!(
        build_scan_status_message(&one, &sets(&[&longer, &whole])),
        format!(
            "{} Answered by credentials: {}… on 1,200. No host answered: {whole}.",
            first(1),
            "n".repeat(39)
        )
    );

    // Ten of them: what fits into 120 characters, and how many more.
    let names: Vec<String> = (0..10).map(|n| format!("{n} {}", "n".repeat(98))).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let line = build_scan_status_message(&answered(&[]), &sets(&names));
    let cut = |n: usize| format!("{n} {}…", "n".repeat(37));
    assert_eq!(
        line,
        format!("{} No host answered: {}, {} and 8 more. Nothing answered SNMP on port 161. Check that this probe can reach the range, that UDP/161 is permitted to it, and that the devices' SNMP ACL allows the probe's IP address.", first(0), cut(0), cut(1))
    );
    assert!(!line.contains("a-secret"));
}

/// A sweep of 4,096 hosts with more to say than the line holds, and these lookups after it.
fn crowded(reverse_dns: ReverseDnsOutcome, netbios: NetbiosOutcome) -> SubnetScanResult {
    SubnetScanResult {
        scanned_host_count: 4_096,
        scanned_ports: vec![161, 1161],
        responded_to_ping_count: Some(0),
        icmp_filtered_fallback_host_count: 4_096,
        reverse_dns_outcome: Some(reverse_dns),
        netbios_outcome: Some(netbios),
        ..SubnetScanResult::default()
    }
}

#[test]
fn a_full_line_keeps_its_first_sentence_and_what_it_says_of_the_names() {
    let unusable = |reason: &str| ReverseDnsOutcome {
        is_reverse_dns_available: false,
        failure_reason: Some(reason.to_string()),
        ..lookups_of(4_096)
    };
    let unbound = NetbiosOutcome {
        queried_address_count: 0,
        is_host_cap_reached: true,
        failure_reason: Some("The UDP socket did not bind in time.".to_string()),
        ..questions_to(4_096)
    };
    let result = crowded(unusable("Connection refused"), unbound);
    let first = "Swept 4,096 hosts: 0 answered ICMP ping, 0 answered SNMP. ";
    let names = " Reverse DNS got no answers (Connection refused). NetBIOS skipped 2,096 hosts over its 2,000-host cap. NetBIOS socket failed (The UDP socket did not bind in time).";
    let line = build_scan_status_message(&result, &sets(&["Core", "Access"]));
    assert_eq!(length(&line), 500);
    assert!(line.starts_with(first), "{line}");
    assert!(line.ends_with(names), "{line}");
    assert_eq!(line.matches('…').count(), 1, "{line}");

    // A sweep that stopped early has more to say first, so the last sentence on names is left out.
    let stopped = SubnetScanResult {
        is_icmp_only_sweep: true,
        is_icmp_sweep_incomplete: true,
        scanned_host_count: 32_768,
        responded_to_ping_count: Some(20_000),
        reverse_dns_outcome: Some(ReverseDnsOutcome {
            not_looked_up_count: 17_000,
            failed_address_count: 1_234,
            is_time_budget_exhausted: true,
            total_budget_ms: 600_000,
            ..lookups_of(20_000)
        }),
        netbios_outcome: Some(NetbiosOutcome {
            queried_address_count: 1_700,
            is_host_cap_reached: true,
            is_time_budget_exhausted: true,
            total_budget_ms: 95_000,
            ..questions_to(18_800)
        }),
        ..result
    };
    let line = build_scan_status_message(&stopped, &[]);
    assert!(
        line.starts_with("This ping sweep stopped early - "),
        "{line}"
    );
    assert!(
        line.ends_with(": 20,000 answered ping. Reverse DNS hit its 10m limit; 17,000 of 20,000 hosts not looked up. Reverse DNS failed for 1,234 of 20,000 hosts; rescan to retry. NetBIOS skipped 16,800 hosts over its 2,000-host cap. …"),
        "{line}"
    );
}

/// Every length of the reason moves the cut by one character, over all the ways to make room.
#[test]
fn a_line_is_cut_after_a_whole_sentence_or_marks_the_cut() {
    let names = sets(&["Core switches", "Access switches", "Printers and phones"]);
    let mut lengths = HashSet::new();
    let mut ways = HashSet::new();
    for error in (0..240).step_by(8) {
        for reason in 0..90 {
            let mut result = crowded(
                ReverseDnsOutcome {
                    is_reverse_dns_available: false,
                    failure_reason: Some("r".repeat(reason)),
                    ..lookups_of(4_096)
                },
                NetbiosOutcome {
                    queried_address_count: 1_990,
                    is_time_budget_exhausted: true,
                    ..questions_to(4_096)
                },
            );
            // Half of them with less to say before the names.
            if error >= 120 {
                result.icmp_filtered_fallback_host_count = 0;
            }
            result.snmp_error_host_count = 1;
            result.most_common_snmp_error = Some("e".repeat(error % 120));
            let line = build_scan_status_message(&result, &names);
            assert!(length(&line) <= 500, "{line}");
            assert!(line.starts_with("Swept 4,096 hosts: 0 answered ICMP ping, 0 answered SNMP. "));

            let [full, short] =
                [NoteForm::Full, NoteForm::Short].map(|form| naming_note(&result, form).join(" "));
            let is_full = line.ends_with(&format!(" {full}"));
            assert!(is_full || line.ends_with(&format!(" {short}")), "{line}");
            let sweep = line.trim_end_matches(if is_full { &full } else { &short });
            let sweep = sweep.trim_end();
            assert!(sweep.ends_with(['.', '…']), "{line}");
            let is_cut = sweep.ends_with('…');
            // A cut leaves at least 20 characters of a sentence, or the mark alone.
            assert!(
                !is_cut || sweep.ends_with(" …") || {
                    let cut = sweep.rsplit(". ").next().unwrap_or_default();
                    length(cut) >= 20
                },
                "{line}"
            );
            assert!(!is_full || !is_cut, "{line}");
            ways.insert((is_full, is_cut, sweep.ends_with(" …")));
            lengths.insert(length(&line));
        }
    }
    assert!(lengths.contains(&500), "{lengths:?}");
    let all = [
        (true, false, false),
        (false, false, false),
        (false, true, false),
        (false, true, true),
    ];
    assert_eq!(ways, HashSet::from(all));
}

fn length(text: &str) -> usize {
    text.chars().count()
}

#[test]
fn a_running_scan_says_its_step_and_how_far_that_is() {
    let running = |phase, answered: Option<usize>, is_icmp_only_sweep| {
        build_scan_progress_message(&SubnetScanProgress {
            swept_host_count: 1_024,
            phase,
            phase_completed_host_count: 12,
            phase_total_host_count: 15_360,
            total_host_count: 32_768,
            discovered_hosts: Vec::new(),
            snmp_responder_count: 3,
            responded_to_ping_count: answered,
            is_icmp_only_sweep,
        })
    };
    let start = "Scan in progress: 1,024 of 32,768 addresses swept so far. ";
    let end = " These results update as the sweep continues.";
    for (line, middle) in [
        (running("icmp", Some(4_000), false), "Checking ping reachability (12 of 15,360). 4,000 answered ICMP ping, 3 answered SNMP."),
        (running("snmp", Some(7), false), "Checking SNMP credentials (12 of 15,360). 7 answered ICMP ping, 3 answered SNMP."),
        (running("snmp-fallback", Some(0), false), "Checking SNMP on addresses that did not answer ping (12 of 15,360). 0 answered ICMP ping, 3 answered SNMP."),
        (running("snmp", None, false), "Checking SNMP credentials (12 of 15,360). the ICMP pre-sweep is unavailable on this probe, so every address is being probed over SNMP, 3 answered SNMP."),
        (running("icmp", Some(12), true), "Checking ping reachability (12 of 15,360). 12 answered ICMP ping (Scan method is ICMP, so no SNMP)."),
    ] {
        assert_eq!(line, format!("{start}{middle}{end}"));
        assert!(length(&line) <= 500);
    }
}

/// A switch refuses each of two sets of credentials with another error.
#[tokio::test]
async fn of_two_equally_common_snmp_errors_each_scan_quotes_the_same() -> Result<(), BoxError> {
    let agent = SnmpAgent::holding(Vec::new()).await?;
    agent.refuse(|asked| match asked.community.as_deref() {
        Some("old") => Some((5, 0)),
        _ => Some((16, 0)),
    });
    let mut snmp_configs = sets(&["Old", "New"]);
    snmp_configs[0].community = "old".to_string();
    for set in &mut snmp_configs {
        set.port = agent.address.port();
    }
    let params = SubnetScanParams {
        cidr: "127.0.0.1/32".to_string(),
        is_snmp_enabled: true,
        snmp_configs,
        max_concurrency_override: 0,
        snmp_timeout_ms: 2_500,
        fping_bin: "fping".to_string(),
        force_ping_unavailable_for_tests: true,
    };
    for _ in 0..10 {
        let result = sweep_subnet(&params, Arc::default(), |_| {}).await?;
        assert_eq!(result.snmp_error_host_count, 1);
        assert_eq!(
            result.most_common_snmp_error.as_deref(),
            Some("SNMP agent returned error-status 16 at index 0")
        );
    }
    Ok(())
}

/// Of two hosts that drop ping one is a switch, and the other never answers.
#[tokio::test]
async fn a_scan_tells_each_second_what_it_is_waiting_for() -> Result<(), BoxError> {
    let name = json!([["1.3.6.1.2.1.1.5.0", "OctetString", "core-sw"]]);
    let agent = SnmpAgent::holding(held(&name).ok_or("a device")?).await?;
    let port = agent.address.port();
    let _silent = UdpSocket::bind(("127.0.0.2", port)).await?;
    // It takes its time, and hears only the probe itself.
    let dir = tempfile::tempdir()?;
    let fping = write_script(
        dir.path(),
        "fping",
        "asked=$(cat)\n[ \"$asked\" = 127.0.0.1 ] && echo 127.0.0.1 && exit 0\nsleep 1.4\nexit 1",
    )?;
    let mut set = sets(&["Core"]);
    set[0].port = port;
    let params = SubnetScanParams {
        cidr: "127.0.0.1-2".to_string(),
        is_snmp_enabled: true,
        snmp_configs: set,
        max_concurrency_override: 0,
        snmp_timeout_ms: 2_500,
        fping_bin: fping.to_string_lossy().into_owned(),
        force_ping_unavailable_for_tests: false,
    };
    let mut told = Vec::new();
    let result = sweep_subnet(&params, Arc::default(), |progress| {
        told.push((
            progress.phase,
            progress.phase_completed_host_count,
            progress.phase_total_host_count,
            progress.snmp_responder_count,
        ));
    })
    .await?;
    told.dedup();
    assert_eq!(
        told,
        [
            ("icmp", 0, 2, 0),
            ("icmp", 2, 2, 0),
            ("snmp-fallback", 1, 2, 1),
            ("snmp-fallback", 2, 2, 1),
        ]
    );
    assert_eq!(result.icmp_filtered_fallback_host_count, 2);
    Ok(())
}
