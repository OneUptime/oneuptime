//! The line under a network scan: how far a running sweep is, and what came of a finished one.
//!
//! It holds 500 characters. The first sentence and what is said of the hosts' names are never cut,
//! as nothing else in the product says it; the sentences between them give way.

use super::*;

/// Characters the name of one set of credentials may take, and those of all sets together.
const MAX_CREDENTIAL_NAME_LEN: usize = 40;
const MAX_CREDENTIAL_NAMES_LEN: usize = 120;
/// Characters of a quoted reason in a full sentence, and in a short one.
const MAX_REASON_LEN: usize = 80;
const MAX_SHORT_REASON_LEN: usize = 40;
/// Where less than this would be left of a sentence, "…" alone stands for it.
const MIN_CUT_SENTENCE_LEN: usize = 20;

/// What is said of the hosts' names comes in two lengths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NoteForm {
    Full,
    Short,
}

/// Builds the operator-facing in-progress status message (`buildScanProgressMessage` parity).
pub fn build_scan_progress_message(progress: &SubnetScanProgress) -> String {
    let step = match progress.phase {
        "icmp" => "Checking ping reachability",
        "snmp" => "Checking SNMP credentials",
        "snmp-fallback" => "Checking SNMP on addresses that did not answer ping",
        _ => "",
    };
    let step = if step.is_empty() {
        String::new()
    } else {
        format!(
            "{step} ({} of {}). ",
            count(progress.phase_completed_host_count),
            count(progress.phase_total_host_count),
        )
    };
    let answers = match progress.responded_to_ping_count {
        alive if progress.is_icmp_only_sweep => format!(
            "{} answered ICMP ping (Scan method is ICMP, so no SNMP)",
            count(alive.unwrap_or(0)),
        ),
        Some(alive) => format!(
            "{} answered ICMP ping, {} answered SNMP",
            count(alive),
            count(progress.snmp_responder_count),
        ),
        None => format!(
            "the ICMP pre-sweep is unavailable on this probe, so every address is being probed over SNMP, {} answered SNMP",
            count(progress.snmp_responder_count),
        ),
    };
    clip_status_message(&format!(
        "Scan in progress: {} of {} addresses swept so far. {step}{answers}. These results update as the sweep continues.",
        count(progress.swept_host_count),
        count(progress.total_host_count),
    ))
}

/// Builds the final operator-facing status summary (`buildScanStatusMessage` parity), <= 500 chars.
pub fn build_scan_status_message(
    result: &SubnetScanResult,
    snmp_configs: &[DiscoverySnmpConfig],
) -> String {
    let (first, others) = if result.is_icmp_only_sweep {
        ping_sweep_sentences(result)
    } else {
        snmp_sweep_sentences(result, snmp_configs)
    };
    fit_into_line(&first, &others, result)
}

/// What must be said of a sweep by ping alone, and what may give way.
fn ping_sweep_sentences(result: &SubnetScanResult) -> (String, Vec<String>) {
    let alive = result.responded_to_ping_count.unwrap_or(0);
    let caveat = if result.is_icmp_sweep_incomplete {
        "This ping sweep stopped early - the probe could not keep sending ICMP echo requests, so an unknown part of the range was never checked. The hosts reported are the ones confirmed before it stopped. "
    } else {
        ""
    };
    let first = format!(
        "{caveat}Swept {} with ICMP ping only (Scan method is ICMP, so no SNMP): {} answered ping.",
        hosts(result.scanned_host_count),
        count(alive),
    );
    let mut others = Vec::new();
    if alive == 0 {
        others.push("Nothing answered ICMP ping. Check that this probe can reach the range and that ICMP echo is permitted to it. Hosts that drop ping - Windows hosts do by default, and management VLANs often do - cannot be found by an ICMP-only scan; switch the scan to SNMP if you expect managed devices.".to_string());
    }
    (first, others)
}

/// The same of a sweep that asked over SNMP.
fn snmp_sweep_sentences(
    result: &SubnetScanResult,
    snmp_configs: &[DiscoverySnmpConfig],
) -> (String, Vec<String>) {
    let responders = result
        .discovered_hosts
        .iter()
        .filter(|h| h.snmp_reachable)
        .count();
    let swept = hosts(result.scanned_host_count);
    let first = match result.responded_to_ping_count {
        Some(alive) => format!(
            "Swept {swept}: {} answered ICMP ping, {} answered SNMP.",
            count(alive),
            count(responders),
        ),
        None => format!(
            "Swept {swept} via SNMP (ICMP pre-sweep unavailable on this probe): {} answered SNMP.",
            count(responders),
        ),
    };

    let mut others = Vec::new();
    if result.icmp_filtered_fallback_host_count > 0 {
        others.push(format!(
            "No host answered SNMP among those that replied to ICMP, so all {} ICMP-silent hosts were probed over SNMP as well (ICMP is likely filtered on this network).",
            count(result.icmp_filtered_fallback_host_count),
        ));
    }
    if result.snmp_error_host_count > 0 {
        if let Some(error) = &result.most_common_snmp_error {
            let stop = if error.ends_with(['.', '!', '?', '…']) {
                ""
            } else {
                "."
            };
            others.push(format!(
                "{} replied with an SNMP error rather than silence; most common: {error}{stop}",
                hosts(result.snmp_error_host_count),
            ));
        }
    }
    if snmp_configs.len() > 1 {
        let mut answered = Vec::new();
        let mut silent = Vec::new();
        for config in snmp_configs {
            let name = cut_to(&config.label, MAX_CREDENTIAL_NAME_LEN);
            match result.responder_count_by_config_id.get(&config.id) {
                Some(&n) if n > 0 => answered.push(format!("{name} on {}", count(n))),
                _ => silent.push(name),
            }
        }
        if !answered.is_empty() {
            others.push(format!("Answered by credentials: {}.", listed(&answered)));
        }
        if !silent.is_empty() {
            others.push(format!("No host answered: {}.", listed(&silent)));
        }
    }
    if responders == 0 && result.snmp_error_host_count == 0 {
        let ports = match result.scanned_ports.as_slice() {
            [] => "161".to_string(),
            ports => ports
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        };
        let label = if result.scanned_ports.len() > 1 {
            "ports"
        } else {
            "port"
        };
        others.push(format!(
            "Nothing answered SNMP on {label} {ports}. Check that this probe can reach the range, that UDP/{ports} is permitted to it, and that the devices' SNMP ACL allows the probe's IP address."
        ));
    }
    (first, others)
}

/// What a scan's reverse DNS and NetBIOS lookups left without a name, and why, as whole sentences.
/// Nothing is said of lookups that were answered, whatever the answer.
pub(super) fn naming_note(result: &SubnetScanResult, form: NoteForm) -> Vec<String> {
    let mut sentences = shortest_in(form, |form| reverse_dns_note(result, form));
    sentences.extend(shortest_in(form, |form| netbios_note(result, form)));
    sentences
}

/// A note in the form asked for. The short form is meant to save room, so where it is the longer
/// of the two, the full one stays.
fn shortest_in(form: NoteForm, note: impl Fn(NoteForm) -> Vec<String>) -> Vec<String> {
    let full = note(NoteForm::Full);
    if form == NoteForm::Full {
        return full;
    }
    let short = note(NoteForm::Short);
    if length(&short.join(" ")) <= length(&full.join(" ")) {
        short
    } else {
        full
    }
}

fn reverse_dns_note(result: &SubnetScanResult, form: NoteForm) -> Vec<String> {
    let Some(outcome) = result
        .reverse_dns_outcome
        .as_ref()
        .filter(|outcome| outcome.address_count > 0)
    else {
        return Vec::new();
    };
    let total = outcome.address_count;
    let all = hosts(total);
    let named = outcome.named_address_count.min(total);

    if !outcome.is_reverse_dns_available {
        let reason = quoted(outcome.failure_reason.as_deref(), form)
            .map(|reason| format!(" ({reason})"))
            .unwrap_or_default();
        if form == NoteForm::Short {
            return vec![format!("Reverse DNS got no answers{reason}.")];
        }
        // No DNS server answered, so a name that is there came from the hosts file.
        let who = match (named, total) {
            (0, 1) => "the one host got no reverse DNS name".to_string(),
            (0, _) => format!("none of the {all} got a reverse DNS name"),
            _ => format!(
                "only the {} of {all} listed in the probe's hosts file got a reverse DNS name",
                count(named)
            ),
        };
        return vec![format!(
            "Reverse DNS lookups from this probe got no answers{reason}, so {who} - check the probe's DNS resolver and the reverse DNS zone for this range."
        )];
    }

    let mut sentences = Vec::new();
    if outcome.is_time_budget_exhausted {
        let limit = time_limit(outcome.total_budget_ms, form);
        let left = outcome.not_looked_up_count;
        sentences.push(match form {
            NoteForm::Short if left > 0 => format!(
                "Reverse DNS hit its {limit}; {} of {all} not looked up.",
                count(left)
            ),
            NoteForm::Short => format!(
                "Reverse DNS hit its {limit} after naming {} of {all}.",
                count(named)
            ),
            NoteForm::Full => {
                let left = if left > 0 {
                    format!("; {} never looked up", count_was(left))
                } else {
                    String::new()
                };
                // A longer time than the longest one that can be set is no advice.
                let advice = if outcome.total_budget_ms < MAX_REVERSE_DNS_TOTAL_BUDGET_OVERRIDE_MS {
                    " (raise PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS on the probe to allow longer)"
                } else {
                    ""
                };
                format!(
                    "Reverse DNS named {} of {all} before its {limit}{left}{advice}.",
                    count(named)
                )
            }
        });
    }
    let failed = outcome.failed_address_count.min(total - named);
    if failed > 0 {
        let which = if failed < total {
            format!("{} of {all}", count(failed))
        } else if total == 1 {
            "the one host".to_string()
        } else {
            format!("all {all}")
        };
        sentences.push(match form {
            NoteForm::Short => format!("Reverse DNS failed for {which}; rescan to retry."),
            NoteForm::Full => format!(
                "Reverse DNS lookups failed for {which}; hover the (i) beside an unnamed host for the reason, and rescan to try again."
            ),
        });
    }
    sentences
}

fn netbios_note(result: &SubnetScanResult, form: NoteForm) -> Vec<String> {
    let is_short = form == NoteForm::Short;
    let Some(outcome) = &result.netbios_outcome else {
        return match (result.is_netbios_lookup_skipped_on_global_probe, form) {
            (false, _) => Vec::new(),
            (true, NoteForm::Short) => vec!["NetBIOS skipped: this is a global probe.".to_string()],
            (true, NoteForm::Full) => vec!["NetBIOS names were not looked up: this is a global probe, and global probes never send NetBIOS queries.".to_string()],
        };
    };
    if outcome.candidate_address_count == 0 {
        return Vec::new();
    }
    let mut sentences = Vec::new();
    if outcome.is_host_cap_reached {
        let left = outcome
            .eligible_address_count
            .saturating_sub(outcome.max_hosts);
        sentences.push(if is_short {
            format!(
                "NetBIOS skipped {} over its {}-host cap.",
                hosts(left),
                count(outcome.max_hosts)
            )
        } else {
            let were = if left == 1 { "host was" } else { "hosts were" };
            let advice = if outcome.max_hosts < MAX_NETBIOS_MAX_HOSTS_OVERRIDE {
                " (raise PROBE_DISCOVERY_NETBIOS_MAX_HOSTS on the probe to ask more)"
            } else {
                ""
            };
            format!(
                "NetBIOS lookups are capped at {} per scan, so {} {were} not asked{advice}.",
                hosts(outcome.max_hosts),
                count(left)
            )
        });
    }
    let named = outcome.named_address_count;
    if let Some(reason) = quoted(outcome.failure_reason.as_deref(), form) {
        // A socket that never opened has used up the time as well, but more time would not help.
        sentences.push(if is_short {
            format!("NetBIOS socket failed ({reason}).")
        } else if outcome.queried_address_count == 0 {
            format!("NetBIOS lookups did not run because the probe's UDP socket failed ({reason}).")
        } else {
            let after = if named > 0 {
                format!(" after naming {}", hosts(named))
            } else {
                String::new()
            };
            format!(
                "NetBIOS lookups stopped because the probe's UDP socket failed ({reason}){after}."
            )
        });
    } else if outcome.is_time_budget_exhausted {
        let limit = time_limit(outcome.total_budget_ms, form);
        let to_ask = outcome.eligible_address_count.min(outcome.max_hosts);
        let all = hosts(to_ask);
        let named = count(named.min(to_ask));
        let left = to_ask.saturating_sub(outcome.queried_address_count);
        sentences.push(match (form, left) {
            (NoteForm::Short, 0) => {
                format!("NetBIOS hit its {limit} after naming {named} of {all}.")
            }
            (NoteForm::Short, _) => format!(
                "NetBIOS hit its {limit}; {} of {all} not queried.",
                count(left)
            ),
            (NoteForm::Full, 0) => format!("NetBIOS named {named} of {all} before its {limit}."),
            (NoteForm::Full, _) => format!(
                "NetBIOS named {named} of {all} before its {limit}; {} never queried.",
                count_was(left)
            ),
        });
    }
    sentences
}

/// One line of at most 500 characters: `first`, `others` and what is said of the hosts' names. Where
/// that is too long the names are told in short; then `others` give way; and only when the names
/// have no room beside `first`, the last sentences about them are left out.
fn fit_into_line(first: &str, others: &[String], result: &SubnetScanResult) -> String {
    let short = naming_note(result, NoteForm::Short);
    for note in [naming_note(result, NoteForm::Full), short.clone()] {
        let line = joined(&[first, &others.join(" "), &note.join(" ")]);
        if length(&line) <= MAX_STATUS_MESSAGE_LEN {
            return line;
        }
    }
    let room = MAX_STATUS_MESSAGE_LEN.saturating_sub(length(first) + 1);
    let note = whole_sentences(&short, room);
    let others = if note != short.join(" ") {
        String::new()
    } else if note.is_empty() {
        opening_of(others, room)
    } else {
        opening_of(others, room.saturating_sub(length(&note) + 1))
    };
    clip_status_message(&joined(&[first, &others, &note]))
}

/// As much of `sentences` as `room` holds. The first one that does not fit is cut, or left out when
/// too little of it would remain; either way "…" says that something is missing.
fn opening_of(sentences: &[String], room: usize) -> String {
    let mut kept = String::new();
    for sentence in sentences {
        let gap = if kept.is_empty() { "" } else { " " };
        let left = room.saturating_sub(length(&kept) + gap.len());
        if length(sentence) > left {
            if left >= MIN_CUT_SENTENCE_LEN {
                kept = format!("{kept}{gap}{}", cut_to(sentence, left));
            } else if left > 0 {
                kept = format!("{kept}{gap}…");
            }
            break;
        }
        kept = format!("{kept}{gap}{sentence}");
    }
    kept
}

/// The sentences that `room` holds whole, from the first on, and "…" for the ones left out.
fn whole_sentences(sentences: &[String], room: usize) -> String {
    let all = sentences.join(" ");
    if length(&all) <= room {
        return all;
    }
    (0..sentences.len())
        .rev()
        .map(|kept| joined(&[&sentences[..kept].join(" "), "…"]))
        .find(|line| length(line) <= room)
        .unwrap_or_default()
}

/// The names that fit into the room for them, and how many more there are. The first is always
/// there, as a number alone says nothing.
fn listed(names: &[String]) -> String {
    let fitting = (1..names.len())
        .take_while(|&n| length(&names[..=n].join(", ")) <= MAX_CREDENTIAL_NAMES_LEN)
        .count();
    let (kept, dropped) = names.split_at(names.len().min(fitting + 1));
    let kept = kept.join(", ");
    match dropped.len() {
        0 => kept,
        more => format!("{kept} and {more} more"),
    }
}

/// A lookup's reason as it stands in brackets: without the full stop at its end.
fn quoted(reason: Option<&str>, form: NoteForm) -> Option<String> {
    let reason = reason.map(str::trim).filter(|reason| !reason.is_empty())?;
    let without_stop = reason.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let room = match form {
        NoteForm::Full => MAX_REASON_LEN,
        NoteForm::Short => MAX_SHORT_REASON_LEN,
    };
    let reason = if without_stop.is_empty() {
        reason
    } else {
        without_stop
    };
    Some(cut_to(reason, room))
}

/// "4m 35s time limit", or "4m 35s limit" in short.
fn time_limit(budget_ms: u64, form: NoteForm) -> String {
    match (format_duration(budget_ms), form) {
        (None, _) => "time limit".to_string(),
        (Some(budget), NoteForm::Short) => format!("{budget} limit"),
        (Some(budget), NoteForm::Full) => format!("{budget} time limit"),
    }
}

/// A time as a person reads it, as "250ms", "45s", "4m 35s" or "10m"; `None` for none at all.
pub(super) fn format_duration(ms: u64) -> Option<String> {
    if ms < 1_000 {
        return (ms > 0).then(|| format!("{ms}ms"));
    }
    let seconds = (ms + 500) / 1_000;
    Some(match (seconds / 60, seconds % 60) {
        (0, seconds) => format!("{seconds}s"),
        (minutes, 0) => format!("{minutes}m"),
        (minutes, seconds) => format!("{minutes}m {seconds}s"),
    })
}

fn count(n: usize) -> String {
    format_number_en_us(n as u64)
}

/// "1 host", "4,000 hosts".
fn hosts(n: usize) -> String {
    let noun = if n == 1 { "host" } else { "hosts" };
    format!("{} {noun}", count(n))
}

/// "1 was", "4 were".
fn count_was(n: usize) -> String {
    let verb = if n == 1 { "was" } else { "were" };
    format!("{} {verb}", count(n))
}

fn length(text: &str) -> usize {
    text.chars().count()
}

/// The parts that say something, with a space between them.
fn joined(parts: &[&str]) -> String {
    let parts: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(" ")
}

pub(super) fn clip_status_message(message: &str) -> String {
    cut_to(message, MAX_STATUS_MESSAGE_LEN)
}

/// `text`, or what `max` characters hold of it with "…" at its end.
fn cut_to(text: &str, max: usize) -> String {
    if length(text) <= max {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}
