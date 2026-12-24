//! Reads what an RDAP service says about a domain (RFC 9083, `RdapDomainParser.ts`).

use super::domain_lookup::{normalize_domain, normalize_domain_date, normalize_domain_status};
use crate::wire::{DomainLookupMethod, DomainMonitorResponse};
use serde_json::Value;

/// How many entries inside each other are searched for the registrar.
const DEEPEST_ENTRY: usize = 4;

/// `value` as text without the spaces around it, `None` when nothing is left of it.
fn text(value: Option<&Value>) -> Option<&str> {
    value?
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// The items of a list. Some services write one item without the list around it.
fn items(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(items)) => items,
        Some(item) => std::slice::from_ref(item),
        None => &[],
    }
}

/// The entry of the registrar: at the top, or else inside another entry.
fn registrar_in(entries: &[Value], deeper: usize) -> Option<&Value> {
    let is_registrar = |entry: &&Value| {
        let mut roles = items(entry.get("roles")).iter();
        roles.any(|role| text(Some(role)).is_some_and(|r| r.eq_ignore_ascii_case("registrar")))
    };
    entries.iter().find(is_registrar).or_else(|| {
        let deeper = deeper.checked_sub(1)?;
        let mut inside = entries.iter().map(|entry| items(entry.get("entities")));
        inside.find_map(|entries| registrar_in(entries, deeper))
    })
}

/// What the card of an entry (jCard, RFC 7095) says under `name`.
fn on_card<'a>(entry: &'a Value, name: &str) -> Option<&'a str> {
    items(entry.pointer("/vcardArray/1"))
        .iter()
        .filter(|line| text(line.get(0)).is_some_and(|of| of.eq_ignore_ascii_case(name)))
        .find_map(|line| {
            items(line.get(3))
                .iter()
                .find_map(|value| text(Some(value)))
        })
}

/// The page of the registrar: the link that is `about` it, or else the page on its card or, as
/// .ch has it, in its entry, and the first link only without any of them. That one is mostly the
/// address of the entry at the registry (`self`).
fn page_of(registrar: &Value) -> Option<&str> {
    let mut links = items(registrar.get("links")).iter();
    let is_about = |link: &&Value| {
        text(link.get("rel")).is_some_and(|what_for| what_for.eq_ignore_ascii_case("about"))
    };
    let mut about = links.clone().filter(is_about);
    about
        .find_map(|link| text(link.get("href")))
        .or_else(|| on_card(registrar, "url"))
        .or_else(|| text(registrar.get("url")))
        .or_else(|| links.find_map(|link| text(link.get("href"))))
}

/// The day of the first event of this kind. The kind `last update of RDAP database` is about the
/// service and not about the domain: it is the moment of the question.
fn day_of(rdap: &Value, kind: &str) -> Option<String> {
    items(rdap.get("events"))
        .iter()
        .filter(|event| {
            text(event.get("eventAction")).is_some_and(|action| action.eq_ignore_ascii_case(kind))
        })
        .find_map(|event| normalize_domain_date(text(event.get("eventDate"))?))
}

/// `values` once each, in their order, or `None` when there is none.
fn once_each(values: impl Iterator<Item = String>) -> Option<Vec<String>> {
    let mut listed = Vec::new();
    for value in values {
        if !value.is_empty() && !listed.contains(&value) {
            listed.push(value);
        }
    }
    (!listed.is_empty()).then_some(listed)
}

fn looks_like_ip_glue(value: &str) -> bool {
    value.contains(':')
        || (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
}

/// Parses an RFC 9083 RDAP domain JSON response into `DomainMonitorResponse`.
pub fn parse_rdap_json(
    domain_name: &str,
    rdap: &Value,
    response_time_in_ms: f64,
) -> DomainMonitorResponse {
    let registrar = registrar_in(items(rdap.get("entities")), DEEPEST_ENTRY);
    let name = registrar.and_then(|entry| on_card(entry, "fn").or_else(|| on_card(entry, "org")));
    let name_servers = items(rdap.get("nameservers")).iter().filter_map(|server| {
        text(Some(server))
            .or_else(|| text(server.get("ldhName")))
            .or_else(|| text(server.get("unicodeName")))
            .map(normalize_domain)
            .filter(|host| !looks_like_ip_glue(host))
    });
    let statuses = items(rdap.get("status")).iter();
    let dnssec = rdap
        .pointer("/secureDNS/delegationSigned")
        .and_then(Value::as_bool)
        .map(|is_signed| {
            if is_signed {
                "signedDelegation"
            } else {
                "unsigned"
            }
        });

    DomainMonitorResponse {
        is_online: true,
        response_time_in_ms,
        failure_cause: String::new(),
        domain_name: normalize_domain(domain_name),
        registrar: name.map(ToString::to_string),
        registrar_url: registrar.and_then(page_of).map(ToString::to_string),
        created_date: day_of(rdap, "registration"),
        updated_date: day_of(rdap, "last changed"),
        expires_date: day_of(rdap, "expiration"),
        name_servers: once_each(name_servers),
        dnssec: dnssec.map(ToString::to_string),
        domain_status: once_each(
            statuses
                .filter_map(|s| text(Some(s)))
                .map(normalize_domain_status),
        ),
        is_timeout: Some(false),
        probe_attempts: None,
        total_attempts: Some(1),
        lookup_method: Some(DomainLookupMethod::Rdap),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What the registries of these domains answered on 25 December 2026, without their terms
    /// of use. The names, addresses and phone numbers of contacts were replaced by invented ones.
    const ANSWERS: &str = include_str!("../../../tests/fixtures/rdap_answers.json");

    /// The registrar, its page and the three dates in what is recorded of each domain. .app and
    /// .org name the address of the entry at the registry before the registrar's page, and .app
    /// the time of the question before the last change.
    #[test]
    fn recorded_answers_name_the_registrar_and_the_last_change() -> Result<(), serde_json::Error> {
        let answers: Value = serde_json::from_str(ANSWERS)?;
        for (domain, facts) in [
            (
                "google.app",
                [
                    Some("MarkMonitor Inc."),
                    Some("http://www.markmonitor.com"),
                    Some("2018-03-29T16:02:13.209Z"),
                    Some("2026-03-02T10:37:52.278Z"),
                    Some("2027-03-29T16:02:13.209Z"),
                ],
            ),
            (
                "google.org",
                [
                    Some("MarkMonitor Inc."),
                    Some("https://rdap.markmonitor.com/rdap/"),
                    Some("1998-10-21T04:00:00.896Z"),
                    Some("2026-09-23T10:16:34.765Z"),
                    Some("2027-10-20T04:00:00Z"),
                ],
            ),
            (
                "google.com",
                [
                    Some("MarkMonitor Inc."),
                    Some("http://www.markmonitor.com"),
                    Some("1997-09-15T04:00:00Z"),
                    Some("2019-09-09T15:39:04Z"),
                    Some("2028-09-14T04:00:00Z"),
                ],
            ),
            // Its only link is the entry at the registry. The card names the page.
            (
                "google.co.uk",
                [
                    Some("Markmonitor Inc."),
                    Some("https://www.markmonitor.com"),
                    Some("1999-02-14T11:29:16Z"),
                    Some("2026-01-13T10:26:48.349955Z"),
                    Some("2027-02-14T11:29:16Z"),
                ],
            ),
            // Names an organization only, and no last change and no end.
            (
                "google.ch",
                [
                    Some("MarkMonitor"),
                    Some("https://www.markmonitor.com"),
                    Some("1999-05-31T00:00:00Z"),
                    None,
                    None,
                ],
            ),
        ] {
            let record = parse_rdap_json(domain, &answers[domain], 1.0);
            let read = [
                record.registrar.as_deref(),
                record.registrar_url.as_deref(),
                record.created_date.as_deref(),
                record.updated_date.as_deref(),
                record.expires_date.as_deref(),
            ];
            assert_eq!(read, facts, "{domain}");
            assert_eq!(record.name_servers.map(|servers| servers.len()), Some(4));
            assert_eq!(record.dnssec.as_deref(), Some("unsigned"));
            assert!(record.domain_status.is_some());
        }
        Ok(())
    }

    /// The registrar may stand inside another entry, in capital letters and without the list
    /// around its one role, and so may the events and the other lists.
    #[test]
    fn a_registrar_is_found_however_the_service_writes_it() {
        let record = parse_rdap_json(
            "example.com",
            &json!({
                "entities": {
                    "roles": ["registrant"],
                    "entities": [{"entities": [{
                        "roles": " Registrar ",
                        "vcardArray": ["vcard", [
                            ["fn", {}, "text", " "],
                            ["ORG", {}, "text", ["Example Registrar", "Domains"]]
                        ]],
                        "links": [
                            {"rel": "self", "href": "https://registry.example/entity/1"},
                            {"rel": "about"},
                            {"rel": " About ", "href": " https://registrar.example "}
                        ]
                    }]}]
                },
                "events": [
                    {"eventAction": "Last Changed", "eventDate": "never"},
                    {"eventAction": " Last Changed ", "eventDate": "2026-02-03T04:05:06Z"},
                    {"eventAction": "last changed", "eventDate": "2020-01-01T00:00:00Z"},
                    {"eventAction": "EXPIRATION", "eventDate": "2027-01-01T00:00:00Z"}
                ],
                "nameservers": ["NS1.EXAMPLE.COM.", {"unicodeName": "ns2.example.com"}, "192.0.2.1"],
                "status": "client hold"
            }),
            1.0,
        );
        assert_eq!(record.registrar.as_deref(), Some("Example Registrar"));
        assert_eq!(
            record.registrar_url.as_deref(),
            Some("https://registrar.example")
        );
        assert_eq!(record.updated_date.as_deref(), Some("2026-02-03T04:05:06Z"));
        assert_eq!(record.expires_date.as_deref(), Some("2027-01-01T00:00:00Z"));
        assert_eq!(
            record.name_servers,
            Some(vec!["ns1.example.com".into(), "ns2.example.com".into()])
        );
        assert_eq!(record.domain_status, Some(vec!["clientHold".into()]));
    }

    /// Without a page of the registrar the first link counts, whatever it is for. Entries inside
    /// each other are not followed without an end.
    #[test]
    fn the_first_link_is_the_last_resort_and_the_search_ends() {
        let of_registry = json!({"entities": [{
            "roles": ["registrar"],
            "links": [
                {"rel": "self"},
                {"rel": "self", "href": "https://registry.example/entity/1"},
                {"rel": "related", "href": "https://registry.example/entity/1/more"}
            ]
        }]});
        let record = parse_rdap_json("example.com", &of_registry, 1.0);
        assert_eq!(record.registrar, None);
        assert_eq!(
            record.registrar_url.as_deref(),
            Some("https://registry.example/entity/1")
        );

        let mut entry = json!({
            "roles": ["registrar"],
            "vcardArray": ["vcard", [["fn", {}, "text", "Example Registrar"]]]
        });
        let mut found = Vec::new();
        for _ in 0..7 {
            let record = parse_rdap_json("example.com", &json!({"entities": [&entry]}), 1.0);
            found.push(record.registrar.is_some());
            entry = json!({"entities": [entry]});
        }
        assert_eq!(found, [true, true, true, true, true, false, false]);
    }
}
