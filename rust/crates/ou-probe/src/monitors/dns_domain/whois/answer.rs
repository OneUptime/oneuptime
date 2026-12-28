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
    /// Whether the line stands at one of `places`, in the way of [`wording`].
    fn stands_at(&self, places: &[&str]) -> bool {
        places.iter().any(|place| match place.split_once(" >") {
            Some((heading, name)) => self.heading == heading && self.name == name.trim_start(),
            None => self.name == *place,
        })
    }

    /// Whether the line is about the domain itself, and not about its registrar, a contact or a
    /// set of name servers, which have dates and states of their own.
    fn is_of_domain(&self) -> bool {
        !is_aside(&self.heading)
    }
}

/// Whether `heading` stands above something else than the domain.
fn is_aside(heading: &str) -> bool {
    wording::ASIDES.contains(&heading) || wording::ASIDES_WITH_VALUE.contains(&heading)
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
    if is_aside(&bare) || wording::HEADINGS_WITHOUT_COLON.contains(&bare.as_str()) {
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

/// Whether `line` says when the registration of the domain ends.
fn says_an_end(line: &str) -> bool {
    let (name, _) = split_line(line);
    let name = name.as_str();
    wording::EXPIRES_AT_REGISTRAR.contains(&name) || wording::EXPIRES.contains(&name)
}

/// The lines of `text` without comments, each with its heading. A heading ends at the empty line
/// after what stands below it.
fn lines(text: &str) -> Vec<Line<'_>> {
    let mut lines: Vec<Line<'_>> = Vec::new();
    let mut heading = String::new();
    let mut is_filled = false;
    let mut is_first = true;
    let mut rest = text.lines();
    while let Some(line) = rest.next() {
        // `** Registrar:` (.tr)
        let line = line.trim().trim_start_matches('*').trim_start();
        if line.is_empty() {
            if is_filled {
                heading.clear();
            }
            is_first = true;
            continue;
        }
        if line.starts_with(['%', '#']) || line.len() > MAX_LINE_BYTES {
            continue;
        }
        let (mut name, value) = split_line(line);
        let Some(value) = value else {
            heading = name;
            is_filled = false;
            continue;
        };
        is_filled = true;
        if std::mem::take(&mut is_first) && wording::ASIDES_WITH_VALUE.contains(&name.as_str()) {
            // A registrar and a contact have no end. Where one stands below, the paragraph is
            // about the domain, and only starts with the name of its registrar.
            let below = rest.clone().map(str::trim);
            if !below.take_while(|line| !line.is_empty()).any(says_an_end) {
                heading.clone_from(&name);
            }
        }
        if wording::HEADINGS_OF_THE_SERVER.contains(&heading.as_str()) {
            continue;
        }
        // Further name servers below the first (.pl).
        let is_bare = name.is_empty() && heading.is_empty();
        if is_bare && is_valid_domain(&normalize_domain(value)) {
            let above = lines.last();
            name = above.map_or_else(String::new, |line| line.name.clone());
        }
        lines.push(Line {
            heading: heading.clone(),
            name,
            value,
        });
    }
    lines
}

/// What `lines` say at one of `places`, in the order of the answer.
fn at<'a>(lines: &'a [Line<'_>], places: &'a [&str]) -> impl Iterator<Item = &'a Line<'a>> {
    lines.iter().filter(|line| line.stands_at(places))
}

/// The first of `places` at which `lines` say something, and what they say there.
fn first(lines: &[Line<'_>], places: &[&str]) -> Option<String> {
    let mut lines = places
        .iter()
        .filter_map(|place| lines.iter().find(|line| line.stands_at(&[place])));
    lines.next().map(|line| line.value.to_string())
}

/// The first date of the domain at one of `places` that can be read.
fn date(lines: &[Line<'_>], places: &[&str]) -> Option<String> {
    let mut lines = at(lines, places).filter(|line| line.is_of_domain());
    lines.find_map(|line| normalize_domain_date(line.value))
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

    let mut name_servers = Vec::new();
    for line in at(&lines, wording::NAME_SERVERS) {
        // The addresses that some registries put beside a name server are no names.
        for word in line.value.split(|c: char| c.is_whitespace() || c == ',') {
            let host = normalize_domain(word);
            // `DNS` names a name server in .rs, and the domain itself in .dk.
            let is_itself = host == domain_name && line.name == "dns";
            if is_valid_domain(&host)
                && !is_itself
                && host != wording::NO_NAME_SERVER
                && name_servers.len() < MAX_LISTED
                && !name_servers.contains(&host)
            {
                name_servers.push(host);
            }
        }
    }

    let states: Vec<&str> = at(&lines, wording::STATUS)
        .filter(|line| line.is_of_domain())
        .map(|line| line.value)
        .collect();
    let mut domain_status = Vec::new();
    for status in (states.iter()).flat_map(|state| parse_whois_domain_status_line(state)) {
        if domain_status.len() < MAX_LISTED && !domain_status.contains(&status) {
            domain_status.push(status);
        }
    }
    // `Connected (2027/03/31)`: the state, and the day on which the registration ends (.co.jp).
    let end_beside_state = || {
        states.iter().find_map(|state| {
            let (_, beside) = state.split_once('(')?;
            normalize_domain_date(beside.trim_end_matches(')'))
        })
    };

    // .kr says it in Korean first.
    let dnssec = at(&lines, wording::DNSSEC).find(|line| line.value.is_ascii());

    DomainMonitorResponse {
        is_online: true,
        response_time_in_ms,
        failure_cause: String::new(),
        registrar: first(&lines, wording::REGISTRAR),
        registrar_url: first(&lines, wording::REGISTRAR_URL),
        created_date: date(&lines, wording::CREATED),
        updated_date: date(&lines, wording::UPDATED),
        expires_date: date(&lines, wording::EXPIRES_AT_REGISTRAR)
            .or_else(|| date(&lines, wording::EXPIRES))
            .or_else(end_beside_state),
        name_servers: (!name_servers.is_empty()).then_some(name_servers),
        dnssec: dnssec.map(|line| line.value.to_string()),
        domain_status: (!domain_status.is_empty()).then_some(domain_status),
        domain_name,
        is_timeout: Some(false),
        probe_attempts: None,
        total_attempts: Some(1),
        lookup_method: Some(DomainLookupMethod::Whois),
    }
}
