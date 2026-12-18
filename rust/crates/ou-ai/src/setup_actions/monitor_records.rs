//! The monitors a setup makes, one copy for every way in (Node's
//! `Utils/GuidedSetup/WebsiteMonitorRecords` and the defaults of Create Monitor it builds on,
//! `MonitorSteps.getDefaultMonitorSteps`): the address a person types, the name a monitor of it
//! is given, whether a monitor checks it already, and the record Create Monitor would make for
//! it with every default kept - its criteria worded in the language of the person it is made
//! for.

use ou_i18n::ServerTranslator;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// How often a new monitor is checked: Create Monitor's default, every five minutes
/// (`GUIDED_SETUP_MONITORING_INTERVAL`).
pub const GUIDED_SETUP_MONITORING_INTERVAL: &str = "*/5 * * * *";

/// What a monitor is called at most (`MONITOR_NAME_MAX_LENGTH`), in UTF-16 units.
pub const MONITOR_NAME_MAX_LENGTH: usize = 100;

/// How many of the project's newest Website and API monitors are read to find one that checks
/// an address (`MONITORS_CHECKING_ADDRESS_READ_LIMIT`).
pub const MONITORS_CHECKING_ADDRESS_READ_LIMIT: u32 = 200;

/// Why a monitor cannot be made from the project's records (`WEBSITE_MONITOR_SEEDS_MISSING`).
pub const WEBSITE_MONITOR_SEEDS_MISSING: &str = "This project is missing its monitor statuses or severities, so a monitor can't be made here. Create one from Create Monitor instead.";

/// The intervals Create Monitor offers, in minutes, by the cron it saves
/// (`SETUP_MONITOR_INTERVALS`).
pub const SETUP_MONITOR_INTERVALS: [(i64, &str); 7] = [
    (1, "* * * * *"),
    (2, "*/2 * * * *"),
    (5, GUIDED_SETUP_MONITORING_INTERVAL),
    (10, "*/10 * * * *"),
    (15, "*/15 * * * *"),
    (30, "*/30 * * * *"),
    (60, "0 * * * *"),
];

/// The cron of one of Create Monitor's intervals (`getMonitoringIntervalForMinutes`).
pub fn monitoring_interval_for_minutes(minutes: i64) -> &'static str {
    SETUP_MONITOR_INTERVALS
        .iter()
        .find(|(each, _)| *each == minutes)
        .map_or(GUIDED_SETUP_MONITORING_INTERVAL, |(_, cron)| cron)
}

/// The nearest of Create Monitor's intervals to `asked` minutes, the first of two as near
/// (`readCheckEveryMinutes`, after `ToolArgs.getNumber` clamped it).
pub fn nearest_interval_minutes(asked: i64) -> i64 {
    let mut nearest = SETUP_MONITOR_INTERVALS[0].0;
    for (minutes, _) in SETUP_MONITOR_INTERVALS {
        if (minutes - asked).abs() < (nearest - asked).abs() {
            nearest = minutes;
        }
    }
    nearest
}

/// An address a person typed, read as a website monitor checks it (`WebsiteAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebsiteAddress {
    /// The address with its scheme: https when none was typed.
    pub url: String,
    /// Its host, in lower case.
    pub host: String,
    /// What a monitor of it is called: the host, and the path when there is one.
    pub monitor_name: String,
}

/// Whether `text` begins with a scheme (`/^[a-z][a-z0-9+.-]*:\/\//i`).
fn has_scheme(text: &str) -> bool {
    let mut chars = text.char_indices();
    match chars.next() {
        Some((_, first)) if first.is_ascii_alphabetic() => {}
        _ => return false,
    }
    for (index, character) in chars {
        if character == ':' {
            return text[index..].starts_with("://");
        }
        if !(character.is_ascii_alphanumeric() || matches!(character, '+' | '.' | '-')) {
            return false;
        }
    }
    false
}

/// A path without its trailing slashes (`withoutTrailingSlashes`).
fn without_trailing_slashes(path: &str) -> &str {
    path.trim_end_matches('/')
}

/// The first `units` UTF-16 units of `text`, as `String.slice` cuts it.
fn utf16_prefix(text: &str, units: usize) -> String {
    let mut used = 0;
    let mut out = String::new();
    for character in text.chars() {
        used += character.len_utf16();
        if used > units {
            break;
        }
        out.push(character);
    }
    out
}

/// The address `input` names, or `None` when it is no web address a website monitor checks
/// (`parseWebsiteAddress`): http or https, a host with a dot in it, localhost or an IP address,
/// and no user or password.
pub fn parse_website_address(input: &str) -> Option<WebsiteAddress> {
    let text = input.trim();
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return None;
    }
    let with_scheme = if has_scheme(text) {
        text.to_string()
    } else {
        format!("https://{text}")
    };
    let parsed = url::Url::parse(&with_scheme).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host = parsed.host_str()?.to_lowercase();
    if host.is_empty() || (!host.contains('.') && !host.contains(':') && host != "localhost") {
        return None;
    }
    // OneUptime's own URL reads it too (`URL.fromString`): an authority it can name.
    destination_of(&with_scheme)?;
    let path = without_trailing_slashes(parsed.path());
    let port = parsed
        .port()
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    let name = format!("{}{port}{path}", host.strip_prefix("www.").unwrap_or(&host));
    Some(WebsiteAddress {
        url: with_scheme,
        host,
        monitor_name: utf16_prefix(&name, MONITOR_NAME_MAX_LENGTH),
    })
}

/// The address as OneUptime's URL writes it into a monitor's step (`URL.fromString(url)
/// .toString()`): the scheme in lower case, the authority and path as written, a slash after
/// the authority, then the query.
fn destination_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return None;
    }
    let before_query = rest.split('?').next().unwrap_or_default();
    let authority_and_path = before_query.split('#').next().unwrap_or_default();
    let fragment = &before_query[authority_and_path.len()..];
    let mut parts = authority_and_path.splitn(2, '/');
    let authority = parts.next().unwrap_or_default();
    if authority.is_empty() {
        return None;
    }
    let path = parts.next().unwrap_or_default();
    let query = rest
        .split_once('?')
        .map(|(_, query)| query)
        .filter(|query| !query.is_empty());
    let mut destination = format!("{scheme}://{authority}/{path}{fragment}");
    if let Some(query) = query {
        destination.push('?');
        destination.push_str(query);
    }
    Some(destination)
}

/// One address however it was typed (`getWebsiteAddressIdentity`): the scheme, the host and
/// port, the path without its trailing slashes and the query; `None` for text that is no web
/// address, or that names a user or password.
pub fn website_address_identity(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let with_scheme = if has_scheme(trimmed) {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = url::Url::parse(&with_scheme).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    let host = parsed.host_str().unwrap_or_default().to_lowercase();
    let port = parsed
        .port()
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    let search = parsed
        .query()
        .filter(|query| !query.is_empty())
        .map(|query| format!("?{query}"))
        .unwrap_or_default();
    Some(format!(
        "{}://{host}{port}{}{search}",
        parsed.scheme(),
        without_trailing_slashes(parsed.path())
    ))
}

/// Whether two addresses are one (`isSameWebsiteAddress`).
pub fn is_same_website_address(left: &str, right: &str) -> bool {
    website_address_identity(left).is_some_and(|identity| {
        website_address_identity(right).is_some_and(|other| other == identity)
    })
}

/// The address a monitor checks, as its first step names it: "" for none (`getMonitorAddress`).
pub fn monitor_address(monitor_steps: Option<&Value>) -> String {
    let steps = monitor_steps
        .map(|steps| steps.get("value").unwrap_or(steps))
        .and_then(|steps| steps.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array);
    let step = steps.and_then(|steps| steps.first());
    let destination = step
        .map(|step| step.get("value").unwrap_or(step))
        .and_then(|step| step.get("monitorDestination"));
    match destination {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(wrapped)) => match wrapped.get("value") {
            Some(Value::String(text)) => text.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// What is read of a monitor to know whether it checks an address now
/// (`MonitorCheckingFacts`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MonitorCheckingFacts {
    /// Its steps, as stored.
    pub monitor_steps: Option<Value>,
    /// Whether it is archived.
    pub is_archived: bool,
    /// Whether its checks are turned off.
    pub disable_active_monitoring: bool,
}

/// Whether a monitor checks `address` now (`isMonitorCheckingAddress`): its first step asks for
/// the same address, and it is neither archived nor turned off.
pub fn is_monitor_checking_address(
    monitor: &MonitorCheckingFacts,
    address: &WebsiteAddress,
) -> bool {
    if monitor.is_archived || monitor.disable_active_monitoring {
        return false;
    }
    is_same_website_address(
        &monitor_address(monitor.monitor_steps.as_ref()),
        &address.url,
    )
}

/// What a new monitor's default criteria are made with: the project's own statuses and
/// severities (`WebsiteMonitorSeeds`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebsiteMonitorSeeds {
    /// The operational status.
    pub operational_status_id: Uuid,
    /// The offline status.
    pub offline_status_id: Uuid,
    /// The most severe live incident severity.
    pub incident_severity_id: Uuid,
    /// The most severe live alert severity.
    pub alert_severity_id: Uuid,
}

/// One of the project's monitor statuses, in the project's priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeedStatus {
    /// Its id.
    pub id: Uuid,
    /// Whether it is the operational state.
    pub is_operational_state: bool,
    /// Whether it is the offline state.
    pub is_offline_state: bool,
}

/// One of the project's incident or alert severities, in the project's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeedSeverity {
    /// Its id.
    pub id: Uuid,
    /// Whether it is archived.
    pub is_archived: bool,
}

/// The statuses and severities a new monitor's default criteria name, as Create Monitor seeds
/// them (`pickWebsiteMonitorSeeds`); `None` when the project lacks one.
pub fn pick_website_monitor_seeds(
    statuses: &[SeedStatus],
    incident_severities: &[SeedSeverity],
    alert_severities: &[SeedSeverity],
) -> Option<WebsiteMonitorSeeds> {
    let operational = statuses.iter().find(|status| status.is_operational_state)?;
    let offline = statuses.iter().find(|status| status.is_offline_state)?;
    let incident = incident_severities
        .iter()
        .find(|severity| !severity.is_archived)?;
    let alert = alert_severities
        .iter()
        .find(|severity| !severity.is_archived)?;
    Some(WebsiteMonitorSeeds {
        operational_status_id: operational.id,
        offline_status_id: offline.id,
        incident_severity_id: incident.id,
        alert_severity_id: alert.id,
    })
}

/// How a record's words are written: in English, the builders' own words; else in the
/// person's language, as the Dashboard words them (`getRecordWordsTranslator`).
#[derive(Debug, Clone, Copy)]
pub struct RecordWords {
    translator: Option<ServerTranslator>,
}

impl RecordWords {
    /// The words of a record made for someone who reads `language`.
    pub fn for_language(language: Option<&str>) -> Self {
        let translator = ServerTranslator::plain(language);
        Self {
            translator: (translator.language() != "en").then_some(translator),
        }
    }

    /// `template` with the monitor's name filled in.
    fn of_monitor(&self, template: &str, monitor_name: &str) -> String {
        match &self.translator {
            Some(translator) => {
                translator.translate_template(template, &[("monitorName", monitor_name)])
            }
            None => template.replace("{{monitorName}}", monitor_name),
        }
    }
}

/// An id, as a monitor's steps keep one (`ObjectID`).
fn object_id(id: Uuid) -> Value {
    json!({ "_type": "ObjectID", "value": id.to_string() })
}

/// One filter of a criteria.
fn filter(check_on: &str, filter_type: &str, value: Option<i64>) -> Value {
    let mut filter = Map::new();
    filter.insert("checkOn".to_string(), json!(check_on));
    filter.insert("filterType".to_string(), json!(filter_type));
    if let Some(value) = value {
        filter.insert("value".to_string(), json!(value));
    }
    Value::Object(filter)
}

/// The criteria of a new Website or API monitor (`MonitorCriteria.getDefaultMonitorCriteria`):
/// offline when it does not answer, or answers outside 200 to 399, which opens an incident and
/// changes its status; online when it answers 2xx or 3xx.
fn website_criteria(monitor_name: &str, seeds: &WebsiteMonitorSeeds, words: &RecordWords) -> Value {
    let said = |template: &str| words.of_monitor(template, monitor_name);
    let offline_title = said("{{monitorName}} is offline");
    let offline_description =
        said("{{monitorName}} is not responding, or is responding with an error status code.");
    let offline = json!({
        "_type": "MonitorCriteriaInstance",
        "value": {
            "id": Uuid::new_v4().to_string(),
            "monitorStatusId": seeds.offline_status_id.to_string(),
            "filterCondition": "Any",
            "filters": [
                filter("Is Online", "False", None),
                filter("Response Status Code", "Greater Than Or Equal To", Some(400)),
                filter("Response Status Code", "Less Than", Some(200)),
            ],
            "incidents": [{
                "title": offline_title,
                "description": offline_description,
                "incidentSeverityId": object_id(seeds.incident_severity_id),
                "autoResolveIncident": true,
                "id": Uuid::new_v4().to_string(),
                "onCallPolicyIds": [],
            }],
            "alerts": [{
                "title": offline_title,
                "description": offline_description,
                "alertSeverityId": object_id(seeds.alert_severity_id),
                "autoResolveAlert": true,
                "id": Uuid::new_v4().to_string(),
                "onCallPolicyIds": [],
            }],
            "createAlerts": false,
            "changeMonitorStatus": true,
            "createIncidents": true,
            "name": said("Check if {{monitorName}} is offline"),
            "description": said("This criteria checks if the {{monitorName}} is offline or responds with an error status code"),
        }
    });
    let online = json!({
        "_type": "MonitorCriteriaInstance",
        "value": {
            "id": Uuid::new_v4().to_string(),
            "monitorStatusId": seeds.operational_status_id.to_string(),
            "filterCondition": "All",
            "filters": [
                filter("Is Online", "True", None),
                filter("Response Status Code", "Greater Than Or Equal To", Some(200)),
                filter("Response Status Code", "Less Than", Some(400)),
            ],
            "incidents": [],
            "alerts": [],
            "createAlerts": false,
            "changeMonitorStatus": true,
            "createIncidents": false,
            "name": said("Check if {{monitorName}} is online"),
            "description": said("This criteria checks if the {{monitorName}} is online and responds with a 2xx or 3xx status code"),
        }
    });
    json!({
        "_type": "MonitorCriteria",
        "value": { "monitorCriteriaInstanceArray": [offline, online] }
    })
}

/// The monitor Create Monitor would make for `address` with every default kept
/// (`buildWebsiteMonitor`): Website, or API when the person says it is one; the type's criteria
/// named in the person's language; checked every `monitoring_interval`. Its probes are left to
/// the server, which adds the ones a new monitor starts with when the create names none.
pub fn build_website_monitor(
    address: &WebsiteAddress,
    is_api: bool,
    seeds: &WebsiteMonitorSeeds,
    monitoring_interval: &str,
    words: &RecordWords,
) -> Map<String, Value> {
    let monitor_type = if is_api { "API" } else { "Website" };
    let destination = destination_of(&address.url).unwrap_or_else(|| address.url.clone());
    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": Uuid::new_v4().to_string(),
                    "monitorDestination": { "_type": "URL", "value": destination },
                    "monitorCriteria": website_criteria(&address.monitor_name, seeds, words),
                    "requestType": "GET",
                }
            }],
            "defaultMonitorStatusId": seeds.operational_status_id.to_string(),
        }
    });
    let mut monitor = Map::new();
    monitor.insert("name".to_string(), json!(address.monitor_name));
    monitor.insert("monitorType".to_string(), json!(monitor_type));
    monitor.insert("monitorSteps".to_string(), steps);
    monitor.insert("monitoringInterval".to_string(), json!(monitoring_interval));
    monitor
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The golden records Node's `buildWebsiteMonitor` made for these seeds, its ids left out.
    const NODE_WEBSITE_MONITORS: &str = include_str!("fixtures/node_website_monitors.json");

    fn seeds() -> WebsiteMonitorSeeds {
        let id = |text: &str| Uuid::parse_str(text).unwrap_or_default();
        WebsiteMonitorSeeds {
            operational_status_id: id("11111111-1111-1111-1111-111111111111"),
            offline_status_id: id("22222222-2222-2222-2222-222222222222"),
            incident_severity_id: id("33333333-3333-3333-3333-333333333333"),
            alert_severity_id: id("44444444-4444-4444-4444-444444444444"),
        }
    }

    /// `value` with every generated id replaced, as the fixture has them.
    fn without_ids(value: Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .map(|(key, value)| {
                        if key == "id" && value.is_string() {
                            (key, json!("<id>"))
                        } else {
                            (key, without_ids(value))
                        }
                    })
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.into_iter().map(without_ids).collect()),
            other => other,
        }
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_website_and_an_api_monitor_are_the_records_node_made() -> TestResult {
        let expected: Value = serde_json::from_str(NODE_WEBSITE_MONITORS)?;
        let mut made = Vec::new();
        for (typed, is_api) in [
            ("example.com", false),
            ("https://api.example.com/health/", true),
        ] {
            let address = parse_website_address(typed).ok_or("an address")?;
            made.push(Value::Object(build_website_monitor(
                &address,
                is_api,
                &seeds(),
                GUIDED_SETUP_MONITORING_INTERVAL,
                &RecordWords::for_language(Some("en")),
            )));
        }
        assert_eq!(without_ids(Value::Array(made)), without_ids(expected));
        Ok(())
    }

    #[test]
    fn a_monitor_made_for_a_german_reader_has_its_criteria_in_german() -> TestResult {
        let address = parse_website_address("example.com").ok_or("an address")?;
        let monitor = build_website_monitor(
            &address,
            false,
            &seeds(),
            GUIDED_SETUP_MONITORING_INTERVAL,
            &RecordWords::for_language(Some("de")),
        );
        let incident = &monitor["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"]
            ["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"]["incidents"]
            [0];
        assert_eq!(
            incident["description"],
            "example.com antwortet nicht oder mit einem Fehlerstatuscode."
        );
        Ok(())
    }

    #[test]
    fn an_address_is_read_as_the_guided_setup_reads_it() {
        let read = |typed: &str| {
            parse_website_address(typed)
                .map(|address| (address.url, address.host, address.monitor_name))
        };
        assert_eq!(
            read("example.com"),
            Some((
                "https://example.com".to_string(),
                "example.com".to_string(),
                "example.com".to_string()
            ))
        );
        assert_eq!(
            read("http://www.Example.com:8080/status//"),
            Some((
                "http://www.Example.com:8080/status//".to_string(),
                "www.example.com".to_string(),
                "example.com:8080/status".to_string()
            ))
        );
        assert_eq!(
            read("localhost").map(|(_, host, _)| host),
            Some("localhost".to_string())
        );
        // Not addresses a website monitor checks.
        for typed in [
            "",
            "my site",
            "intranet",
            "ftp://example.com",
            "https://ana:secret@example.com",
            "mailto:ana@example.com",
        ] {
            assert_eq!(read(typed), None, "{typed}");
        }
    }

    #[test]
    fn one_address_however_it_was_typed() {
        assert!(is_same_website_address(
            "Example.com",
            "https://example.com/"
        ));
        assert!(is_same_website_address(
            "https://example.com/health/",
            "example.com/health"
        ));
        assert!(!is_same_website_address(
            "http://example.com",
            "https://example.com"
        ));
        assert!(!is_same_website_address("example.com/a", "example.com/b"));
        assert!(!is_same_website_address("example.com?x=1", "example.com"));
        assert!(!is_same_website_address("not an address", "not an address"));
    }

    #[test]
    fn a_monitor_checks_an_address_only_while_it_is_checked() -> TestResult {
        let address = parse_website_address("example.com").ok_or("an address")?;
        let steps = build_website_monitor(
            &address,
            false,
            &seeds(),
            GUIDED_SETUP_MONITORING_INTERVAL,
            &RecordWords::for_language(None),
        )["monitorSteps"]
            .clone();
        let mut facts = MonitorCheckingFacts {
            monitor_steps: Some(steps),
            ..MonitorCheckingFacts::default()
        };
        assert!(is_monitor_checking_address(&facts, &address));
        facts.is_archived = true;
        assert!(!is_monitor_checking_address(&facts, &address));
        facts.is_archived = false;
        facts.disable_active_monitoring = true;
        assert!(!is_monitor_checking_address(&facts, &address));
        Ok(())
    }

    #[test]
    fn the_nearest_interval_is_create_monitors_and_five_minutes_by_default() {
        assert_eq!(nearest_interval_minutes(5), 5);
        assert_eq!(nearest_interval_minutes(7), 5);
        assert_eq!(nearest_interval_minutes(8), 10);
        assert_eq!(nearest_interval_minutes(45), 30);
        assert_eq!(nearest_interval_minutes(1440), 60);
        assert_eq!(monitoring_interval_for_minutes(60), "0 * * * *");
        assert_eq!(
            monitoring_interval_for_minutes(7),
            GUIDED_SETUP_MONITORING_INTERVAL
        );
    }

    #[test]
    fn seeds_are_the_operational_and_offline_statuses_and_the_first_live_severities() {
        let id = |n: u128| Uuid::from_u128(n);
        let statuses = [
            SeedStatus {
                id: id(1),
                is_operational_state: true,
                is_offline_state: false,
            },
            SeedStatus {
                id: id(2),
                is_operational_state: false,
                is_offline_state: false,
            },
            SeedStatus {
                id: id(3),
                is_operational_state: false,
                is_offline_state: true,
            },
        ];
        let severities = [
            SeedSeverity {
                id: id(10),
                is_archived: true,
            },
            SeedSeverity {
                id: id(11),
                is_archived: false,
            },
        ];
        assert_eq!(
            pick_website_monitor_seeds(&statuses, &severities, &severities),
            Some(WebsiteMonitorSeeds {
                operational_status_id: id(1),
                offline_status_id: id(3),
                incident_severity_id: id(11),
                alert_severity_id: id(11),
            })
        );
        assert_eq!(
            pick_website_monitor_seeds(&statuses[..2], &severities, &severities),
            None
        );
    }
}
