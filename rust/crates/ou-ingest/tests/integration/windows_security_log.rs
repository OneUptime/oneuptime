//! Of the Security log, a Windows host's default asks for the events that Security Events reads,
//! and for no others (#12454, #14351): the rest is most of what a domain controller writes. The
//! query names them by id, and so does the reader: an event that the reader learns fails here
//! until the default asks for it too. What an event has to hold for the host to send it, the
//! Dashboard's test of the query and a run of the collector on Windows look at.

use std::collections::BTreeSet;

use chrono::Utc;
use ou_ingest::host_collector::defaults::{default_host_collector_config, UNKNOWN_HOST_FEATURES};
use ou_ingest::host_collector::HostCollectorOsType;
use ou_security::log_parsers::windows::windows_prefilter_groups;
use ou_security::log_parsers::windows::windows_providers::{
    DEFENDER, EVENT_LOG, POWER_SHELL, SECURITY_AUDITING, SYSMON,
};
use ou_security::log_parsers::{parse_security_log_line, SecurityLogLine};
use serde_json::json;

fn windows_default() -> &'static str {
    default_host_collector_config(Some(HostCollectorOsType::Windows), UNKNOWN_HOST_FEATURES)
}

/// The numbers that follow `before` in what the default asks the Security log for of `provider`.
fn asked_for(provider: &str, before: &str) -> Vec<u16> {
    let provider = format!("Provider[@Name='{provider}']");
    windows_default()
        .lines()
        .filter(|line| line.contains("<Select Path=\"Security\">") && line.contains(&provider))
        .flat_map(|line| line.split(before).skip(1))
        .filter_map(|rest| {
            let end = rest.find(|letter: char| !letter.is_ascii_digit());
            rest.get(..end?)?.parse().ok()
        })
        .collect()
}

/// The event ids that the reader knows of `provider`: the scan asks the database for them.
fn read(provider: &str) -> BTreeSet<u16> {
    windows_prefilter_groups()
        .into_iter()
        .filter(|group| group.requires == provider.to_lowercase())
        .flat_map(|group| group.requires_any_of.into_iter().chain(group.any_of))
        .filter_map(|word| word.parse().ok())
        .collect()
}

#[test]
fn the_default_asks_for_the_events_that_are_read_and_for_no_others() {
    let asked = asked_for(SECURITY_AUDITING, "EventID=");
    let ids: BTreeSet<u16> = asked.iter().copied().collect();
    assert_eq!(ids, read(SECURITY_AUDITING));
    assert!(ids.len() > 30, "{ids:?}");
    // Each once, but for a sign-in, whose logon types are asked for a few at a time.
    let others = asked.iter().filter(|id| **id != 4624).count();
    assert_eq!(others, ids.len() - 1, "{asked:?}");

    // The other log cleared, 104, is written to the System log, which the default reads whole.
    assert_eq!(asked_for(EVENT_LOG, "EventID="), [1102]);
    assert_eq!(read(EVENT_LOG), BTreeSet::from([104, 1102]));
}

#[test]
fn of_the_sign_ins_the_default_asks_for_the_logon_types_that_are_read() {
    let is_read = |logon_type: &u16| {
        let body = json!({
            "EventID": 4624,
            "ProviderName": SECURITY_AUDITING,
            "Channel": "Security",
            "Computer": "web-01.example.com",
            "TargetUserName": "alice",
            "LogonType": logon_type.to_string(),
        });
        let line = SecurityLogLine {
            body: body.to_string(),
            time: Utc::now(),
            ..SecurityLogLine::default()
        };
        !parse_security_log_line(&line).is_empty()
    };
    let read: Vec<u16> = (0..=20).filter(is_read).collect();
    assert_eq!(
        asked_for(SECURITY_AUDITING, "Data[@Name='LogonType']='"),
        read
    );
    assert_eq!(read, [2, 8, 9, 10, 11, 12, 13]);
}

/// Sysmon, Defender and PowerShell each write to a log named after the provider, which the reader
/// knows the event by.
#[test]
fn the_default_reads_the_logs_of_the_security_tools_that_are_read() {
    for provider in [SYSMON, DEFENDER, POWER_SHELL] {
        let channel = format!("    channel: {provider}/Operational\n");
        assert_eq!(windows_default().matches(&channel).count(), 1, "{provider}");
    }
}
