//! Reads a WHOIS answer: which of its lines says what about the domain.

use super::wording;
use crate::monitors::dns_domain::domain_lookup::{
    is_valid_domain, normalize_domain, normalize_domain_date, parse_whois_domain_status_line,
};
use crate::wire::{DomainLookupMethod, DomainMonitorResponse};

/// Longest line, longest name and longest list that is read: more is no fact about a domain.
const MAX_LINE_BYTES: usize = 1_000;
const MAX_NAME_BYTES: usize = 60;
const MAX_LISTED: usize = 100;

/// One thing that an answer says, `name: value`, and the heading that it stands below.
struct Line<'a> {
    heading: String,
    name: String,
    value: &'a str,
}

impl Line<'_> {
    /// Whether the line stands at `place`, in the way of [`wording`].
    fn stands_at(&self, place: &str) -> bool {
        match place.split_once(" >") {
            Some((heading, name)) => self.heading == heading && self.name == name.trim_start(),
            None => self.name == place,
        }
    }
}

/// Splits a line into its name, in small letters, and its value. A line without a name has an
/// empty one, and a heading has no value.
fn split_line(line: &str) -> (String, Option<&str>) {
    let small = |name: &str| {
        let words: Vec<&str> = name.split_whitespace().collect();
        words.join(" ").trim_end_matches(['.', ' ']).to_lowercase()
    };
    // `[Name Server]   ns1.example.com` and `p. [Name Server]   ns1.example.com` (.jp), and the
    // heading `[Registrar]` (.lv).
    if let Some((before, rest)) = line.split_once('[') {
        let bracketed = rest.split_once(']').filter(|_| before.len() <= 3);
        if let Some((name, value)) = bracketed.filter(|(name, _)| name.len() <= MAX_NAME_BYTES) {
            let value = value.trim();
            return (small(name), (!value.is_empty()).then_some(value));
        }
    }
    for name in wording::SENTENCES {
        if let (Some(start), Some(value)) = (line.get(..name.len()), line.get(name.len()..)) {
            if start.eq_ignore_ascii_case(name) && value.starts_with(' ') {
                return ((*name).to_string(), Some(value.trim()));
            }
        }
    }
    let bare = small(line);
    if wording::HEADINGS_WITHOUT_COLON.contains(&bare.as_str()) {
        return (bare, None);
    }
    match line.split_once(':') {
        // `https://...`, and `ns1.example.com 2001:db8::1`, have no name.
        Some((name, value))
            if name.len() <= MAX_NAME_BYTES && !value.starts_with("//") && !has_inner_dot(name) =>
        {
            let value = value.trim();
            (small(name), (!value.is_empty()).then_some(value))
        }
        _ => (String::new(), Some(line)),
    }
}

/// Whether `name` holds a dot between two characters of a word, as the name of a host does.
fn has_inner_dot(name: &str) -> bool {
    name.split_whitespace()
        .any(|word| word.trim_matches('.').contains('.') && !word.contains(".."))
}

/// The lines of `text` that are about a domain, without comments, each with its heading. A
/// heading ends at the empty line after what stands below it.
fn lines(text: &str) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    let mut heading = String::new();
    let mut is_filled = false;
    for line in text.lines() {
        // `** Registrar:` (.tr)
        let line = line.trim().trim_start_matches('*').trim_start();
        if line.is_empty() {
            if is_filled {
                heading.clear();
            }
            continue;
        }
        if line.starts_with(['%', '#']) || line.len() > MAX_LINE_BYTES {
            continue;
        }
        match split_line(line) {
            (name, None) => {
                heading = name;
                is_filled = false;
            }
            (name, Some(value)) => {
                is_filled = true;
                if !wording::HEADINGS_OF_THE_SERVER.contains(&heading.as_str()) {
                    lines.push(Line {
                        heading: heading.clone(),
                        name,
                        value,
                    });
                }
            }
        }
    }
    lines
}

/// The values of the lines that stand at one of `places`, in the order of the answer: what is
/// said of the domain stands before what is said of its contacts.
fn at<'a>(lines: &'a [Line<'_>], places: &'a [&str]) -> impl Iterator<Item = &'a str> {
    lines
        .iter()
        .filter(|line| places.iter().any(|place| line.stands_at(place)))
        .map(|line| line.value)
}

/// The first date at one of `places` that can be read.
fn date(lines: &[Line<'_>], places: &[&str]) -> Option<String> {
    at(lines, places).find_map(normalize_domain_date)
}

/// The day on which the registration ends as the registrar has it, if `text` says so.
pub(super) fn end_at_registrar(text: &str) -> Option<String> {
    date(&lines(text), wording::EXPIRES_AT_REGISTRAR)
}

/// Reads what a WHOIS answer says about `domain_name` (`WhoisLookup.ts` + `DomainRecord.ts`).
pub fn parse_whois_text(
    domain_name: &str,
    raw_text: &str,
    response_time_in_ms: f64,
) -> DomainMonitorResponse {
    let domain_name = normalize_domain(domain_name);
    let lines = lines(raw_text);
    let first = |places: &[&str]| at(&lines, places).next().map(ToString::to_string);

    let mut name_servers = Vec::new();
    for value in at(&lines, wording::NAME_SERVERS) {
        // The addresses that some registries put beside a name server are no names, and the
        // `DNS` of .dk is the domain itself.
        for word in value.split(|c: char| c.is_whitespace() || c == ',') {
            let host = normalize_domain(word);
            if is_valid_domain(&host)
                && host != domain_name
                && name_servers.len() < MAX_LISTED
                && !name_servers.contains(&host)
            {
                name_servers.push(host);
            }
        }
    }

    // `State: California`, with a `City`, is the address of a contact (.kz, .mx).
    let has_address = lines.iter().any(|line| line.name == "city");
    let states = lines
        .iter()
        .filter(|line| !(has_address && line.name == "state"))
        .filter(|line| wording::STATUS.iter().any(|place| line.stands_at(place)));
    let mut domain_status = Vec::new();
    for status in states.flat_map(|line| parse_whois_domain_status_line(line.value)) {
        if domain_status.len() < MAX_LISTED && !domain_status.contains(&status) {
            domain_status.push(status);
        }
    }

    DomainMonitorResponse {
        is_online: true,
        response_time_in_ms,
        failure_cause: String::new(),
        registrar: first(wording::REGISTRAR),
        registrar_url: first(wording::REGISTRAR_URL),
        created_date: date(&lines, wording::CREATED),
        updated_date: date(&lines, wording::UPDATED),
        expires_date: date(&lines, wording::EXPIRES_AT_REGISTRAR)
            .or_else(|| date(&lines, wording::EXPIRES)),
        name_servers: (!name_servers.is_empty()).then_some(name_servers),
        dnssec: first(wording::DNSSEC),
        domain_status: (!domain_status.is_empty()).then_some(domain_status),
        domain_name,
        is_timeout: Some(false),
        probe_attempts: None,
        total_attempts: Some(1),
        lookup_method: Some(DomainLookupMethod::Whois),
    }
}
