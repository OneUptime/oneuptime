//! The monitors a setup makes, one copy for every way in (Node's
//! `Utils/GuidedSetup/WebsiteMonitorRecords` and the defaults of Create Monitor it builds on,
//! `MonitorSteps.getDefaultMonitorSteps`): the address or host a person types, the name a
//! monitor of it is given, whether a monitor checks it already, and the record Create Monitor
//! would make for it with every default kept - its criteria worded in the language of the
//! person it is made for - or, for `set_up_monitor`, with the criteria a metric's threshold or a
//! log filter needs.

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

/// How often a monitor is checked when nobody said (`DEFAULT_CHECK_EVERY_MINUTES`).
pub const DEFAULT_CHECK_EVERY_MINUTES: i64 = 5;

/// How many days before its expiry a certificate is warned of
/// (`MonitorCriteriaInstance.DEFAULT_SSL_CERTIFICATE_EXPIRY_WARNING_DAYS`).
pub const DEFAULT_SSL_WARNING_DAYS: i64 = 14;

/// The minutes between checks a call asks for: Create Monitor's nearest, five when it says
/// none (`readCheckEveryMinutes`).
pub fn read_check_every_minutes(args: &Map<String, Value>) -> i64 {
    nearest_interval_minutes(super::arg_number(
        args,
        "checkEveryMinutes",
        DEFAULT_CHECK_EVERY_MINUTES,
        1,
        24 * 60,
    ))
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
pub(super) fn utf16_prefix(text: &str, units: usize) -> String {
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

/// Composes `prefix` followed by `suffix` within `max_units` UTF-16 units, keeping `suffix`
/// intact and trimming trailing whitespace from the clipped prefix so database `varchar`
/// columns accept generated monitor names.
pub(super) fn fit_name_with_suffix(prefix: &str, suffix: &str, max_units: usize) -> String {
    let suffix_units = suffix.encode_utf16().count();
    let room = max_units.saturating_sub(suffix_units);
    let head = utf16_prefix(prefix.trim(), room);
    let head = head.trim_end();
    if head.is_empty() {
        utf16_prefix(suffix.trim(), max_units)
            .trim_end()
            .to_string()
    } else {
        format!("{head}{suffix}")
    }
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
pub fn destination_of(url: &str) -> Option<String> {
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
        self.of_monitor_with(template, monitor_name, &[])
    }

    /// `template` with `values` filled in, in the person's language.
    pub fn of_template(&self, template: &str, values: &[(&str, &str)]) -> String {
        match &self.translator {
            Some(translator) => translator.translate_template(template, values),
            None => values
                .iter()
                .fold(template.to_string(), |text, (name, value)| {
                    text.replace(&format!("{{{{{name}}}}}"), value)
                }),
        }
    }

    /// `template` with the monitor's name and `values` filled in.
    fn of_monitor_with(
        &self,
        template: &str,
        monitor_name: &str,
        values: &[(&str, &str)],
    ) -> String {
        let mut all: Vec<(&str, &str)> = vec![("monitorName", monitor_name)];
        all.extend_from_slice(values);
        match &self.translator {
            Some(translator) => translator.translate_template(template, &all),
            None => all
                .iter()
                .fold(template.to_string(), |text, (name, value)| {
                    text.replace(&format!("{{{{{name}}}}}"), value)
                }),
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

/// A number as a record keeps it: a whole number as one, any other as JSON writes it.
fn record_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        // A whole number within JavaScript's safe range: the cast is exact.
        json!(value as i64)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// An incident a criteria opens (`CriteriaIncident`), as Create Monitor's defaults name it.
fn default_incident(title: &str, description: &str, seeds: &WebsiteMonitorSeeds) -> Value {
    json!({
        "title": title,
        "description": description,
        "incidentSeverityId": object_id(seeds.incident_severity_id),
        "autoResolveIncident": true,
        "id": Uuid::new_v4().to_string(),
        "onCallPolicyIds": [],
    })
}

/// An alert a criteria opens (`CriteriaAlert`), as Create Monitor's defaults name it.
fn default_alert(title: &str, description: &str, seeds: &WebsiteMonitorSeeds) -> Value {
    json!({
        "title": title,
        "description": description,
        "alertSeverityId": object_id(seeds.alert_severity_id),
        "autoResolveAlert": true,
        "id": Uuid::new_v4().to_string(),
        "onCallPolicyIds": [],
    })
}

/// One criteria of a monitor's step (`MonitorCriteriaInstance`).
fn criteria_instance(value: Value) -> Value {
    json!({ "_type": "MonitorCriteriaInstance", "value": value })
}

/// A filter on a metric's value, as a metric monitor's criteria read it.
fn metric_filter(filter_type: &str, value: Value, alias: Option<&str>) -> Value {
    let mut options = Map::new();
    options.insert("metricAggregationType".to_string(), json!("Any Value"));
    if let Some(alias) = alias {
        options.insert("metricAlias".to_string(), json!(alias));
    }
    json!({
        "checkOn": "Metric Value",
        "filterType": filter_type,
        "value": value,
        "metricMonitorOptions": options,
    })
}

/// The offline criteria Create Monitor gives a monitor of `monitor_type`, which opens an
/// incident (`getDefaultOfflineMonitorCriteriaInstance`).
fn default_offline_criteria(
    monitor_type: &str,
    said: &dyn Fn(&str) -> String,
    seeds: &WebsiteMonitorSeeds,
) -> Value {
    let (filters, title, description, name, criteria_description) = match monitor_type {
        "Website" | "API" => (
            vec![
                filter("Is Online", "False", None),
                filter("Response Status Code", "Greater Than Or Equal To", Some(400)),
                filter("Response Status Code", "Less Than", Some(200)),
            ],
            said("{{monitorName}} is offline"),
            said("{{monitorName}} is not responding, or is responding with an error status code."),
            said("Check if {{monitorName}} is offline"),
            said("This criteria checks if the {{monitorName}} is offline or responds with an error status code"),
        ),
        "SSL Certificate" => (
            vec![filter("Is Not A Valid Certificate", "True", None)],
            said("{{monitorName}} certificate is not valid"),
            said("The SSL certificate of {{monitorName}} is not valid, or could not be checked."),
            said("Check if {{monitorName}} certificate is not valid"),
            said("This criteria checks if the {{monitorName}} SSL certificate is not valid or could not be checked"),
        ),
        "Metrics" => (
            vec![metric_filter("Equal To", json!(0), None)],
            said("{{monitorName}} is offline"),
            said("{{monitorName}} is currently offline."),
            said("Check if {{monitorName}} is offline"),
            said("This criteria checks if the {{monitorName}} is offline"),
        ),
        // Ping, IP and Port.
        _ => (
            vec![filter("Is Online", "False", None)],
            said("{{monitorName}} is offline"),
            said("{{monitorName}} is currently offline."),
            said("Check if {{monitorName}} is offline"),
            said("This criteria checks if the {{monitorName}} is offline"),
        ),
    };
    criteria_instance(json!({
        "id": Uuid::new_v4().to_string(),
        "monitorStatusId": seeds.offline_status_id.to_string(),
        "filterCondition": "Any",
        "filters": filters,
        "incidents": [default_incident(&title, &description, seeds)],
        "alerts": [default_alert(&title, &description, seeds)],
        "createAlerts": false,
        "changeMonitorStatus": true,
        "createIncidents": true,
        "name": name,
        "description": criteria_description,
    }))
}

/// The online criteria Create Monitor gives a monitor of `monitor_type`
/// (`getDefaultOnlineMonitorCriteriaInstance`).
fn default_online_criteria(
    monitor_type: &str,
    said: &dyn Fn(&str) -> String,
    seeds: &WebsiteMonitorSeeds,
) -> Value {
    let (filter_condition, filters, name, description) = match monitor_type {
        "Website" | "API" => (
            "All",
            vec![
                filter("Is Online", "True", None),
                filter("Response Status Code", "Greater Than Or Equal To", Some(200)),
                filter("Response Status Code", "Less Than", Some(400)),
            ],
            said("Check if {{monitorName}} is online"),
            said("This criteria checks if the {{monitorName}} is online and responds with a 2xx or 3xx status code"),
        ),
        "SSL Certificate" => (
            "All",
            vec![filter("Is Valid Certificate", "True", None)],
            said("Check if {{monitorName}} certificate is valid"),
            said("This criteria checks if the {{monitorName}} SSL certificate is valid"),
        ),
        "Metrics" => (
            "Any",
            vec![metric_filter("Greater Than", json!(0), None)],
            said("Check if {{monitorName}} is online"),
            said("This criteria checks if the {{monitorName}} is online"),
        ),
        // Ping, IP and Port.
        _ => (
            "All",
            vec![filter("Is Online", "True", None)],
            said("Check if {{monitorName}} is online"),
            said("This criteria checks if the {{monitorName}} is online"),
        ),
    };
    criteria_instance(json!({
        "id": Uuid::new_v4().to_string(),
        "monitorStatusId": seeds.operational_status_id.to_string(),
        "filterCondition": filter_condition,
        "filters": filters,
        "incidents": [],
        "alerts": [],
        "createAlerts": false,
        "changeMonitorStatus": true,
        "createIncidents": false,
        "name": name,
        "description": description,
    }))
}

/// The warning criteria Create Monitor gives an SSL certificate monitor: an alert while the
/// certificate is valid but expires within the warning's days
/// (`getDefaultWarningMonitorCriteriaInstance`).
fn default_ssl_warning_criteria(
    monitor_name: &str,
    seeds: &WebsiteMonitorSeeds,
    words: &RecordWords,
) -> Value {
    let said = |template: &str| words.of_monitor(template, monitor_name);
    let days = DEFAULT_SSL_WARNING_DAYS.to_string();
    criteria_instance(json!({
        "id": Uuid::new_v4().to_string(),
        "filterCondition": "All",
        "filters": [
            filter("Is Valid Certificate", "True", None),
            filter("Expires In Days", "Less Than Or Equal To", Some(DEFAULT_SSL_WARNING_DAYS)),
        ],
        "incidents": [],
        "alerts": [default_alert(
            &said("{{monitorName}} certificate expires soon"),
            &said("The SSL certificate of {{monitorName}} expires soon. Renew it before it expires, so visitors do not see a certificate error."),
            seeds,
        )],
        "createAlerts": true,
        "changeMonitorStatus": false,
        "createIncidents": false,
        "name": said("Check if {{monitorName}} certificate expires soon"),
        "description": words.of_monitor_with(
            "This criteria checks if the {{monitorName}} SSL certificate is valid but expires in {{days}} days or less",
            monitor_name,
            &[("days", &days)],
        ),
    }))
}

/// The criteria Create Monitor gives a new monitor of `monitor_type`
/// (`MonitorCriteria.getDefaultMonitorCriteria`): offline, then the warning of a type that has
/// one, then online.
fn default_criteria(
    monitor_type: &str,
    monitor_name: &str,
    seeds: &WebsiteMonitorSeeds,
    words: &RecordWords,
) -> Vec<Value> {
    let said = |template: &str| words.of_monitor(template, monitor_name);
    let mut instances = vec![default_offline_criteria(monitor_type, &said, seeds)];
    if monitor_type == "SSL Certificate" {
        instances.push(default_ssl_warning_criteria(monitor_name, seeds, words));
    }
    instances.push(default_online_criteria(monitor_type, &said, seeds));
    instances
}

/// The criteria array, as a step keeps it.
fn criteria_of(instances: Vec<Value>) -> Value {
    json!({
        "_type": "MonitorCriteria",
        "value": { "monitorCriteriaInstanceArray": instances }
    })
}

/// A metric's or log's own criteria: when it triggers, the offline status and an incident or an
/// alert, which resolves itself; when it is back, the operational status
/// (`buildMonitorStepsForPlan`). Said in English, as Node wrote them.
fn trigger_and_recovery(
    trigger: (&str, &str, Value),
    recovery: (&str, &str, Value),
    opened: (&str, &str),
    open_incident: bool,
    seeds: &WebsiteMonitorSeeds,
) -> Value {
    let (title, description) = opened;
    let incidents = if open_incident {
        vec![json!({
            "title": title,
            "description": description,
            "incidentSeverityId": object_id(seeds.incident_severity_id),
            "autoResolveIncident": true,
            "id": Uuid::new_v4().to_string(),
        })]
    } else {
        Vec::new()
    };
    let alerts = if open_incident {
        Vec::new()
    } else {
        vec![json!({
            "title": title,
            "description": description,
            "alertSeverityId": object_id(seeds.alert_severity_id),
            "autoResolveAlert": true,
            "id": Uuid::new_v4().to_string(),
        })]
    };
    let (trigger_name, trigger_description, trigger_filter) = trigger;
    let (recovery_name, recovery_description, recovery_filter) = recovery;
    criteria_of(vec![
        criteria_instance(json!({
            "id": Uuid::new_v4().to_string(),
            "name": trigger_name,
            "description": trigger_description,
            "monitorStatusId": seeds.offline_status_id.to_string(),
            "filterCondition": "All",
            "filters": [trigger_filter],
            "changeMonitorStatus": true,
            "createIncidents": open_incident,
            "createAlerts": !open_incident,
            "incidents": incidents,
            "alerts": alerts,
        })),
        criteria_instance(json!({
            "id": Uuid::new_v4().to_string(),
            "name": recovery_name,
            "description": recovery_description,
            "monitorStatusId": seeds.operational_status_id.to_string(),
            "filterCondition": "All",
            "filters": [recovery_filter],
            "changeMonitorStatus": true,
            "createIncidents": false,
            "createAlerts": false,
            "incidents": [],
            "alerts": [],
        })),
    ])
}

/// A service's id, as a step's telemetry filter keeps it.
fn service_ids(service_id: Option<Uuid>) -> Value {
    Value::Array(service_id.map(object_id).into_iter().collect())
}

/// A number as JavaScript writes it in a sentence (`String(number)`).
pub fn js_number_text(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let magnitude = value.abs();
    if (1e-6..1e21).contains(&magnitude) {
        return format!("{value}");
    }
    // An exponent, signed as JavaScript signs it: 1e+21, 1e-7.
    let written = format!("{value:e}");
    match written.split_once('e') {
        Some((mantissa, exponent)) if !exponent.starts_with('-') => {
            format!("{mantissa}e+{exponent}")
        }
        _ => written,
    }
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
                    "monitorCriteria": criteria_of(default_criteria(
                        monitor_type,
                        &address.monitor_name,
                        seeds,
                        words,
                    )),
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

/// Whether `text` is an IPv4 address as OneUptime reads one (`IP.isIPv4`): four numbers from 0
/// to 255, none with a leading zero.
fn is_ipv4(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.len() <= 3
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (part.len() == 1 || !part.starts_with('0'))
                && part.parse::<u16>().is_ok_and(|number| number <= 255)
        })
}

/// Whether `text` is an IPv6 address as OneUptime reads one (`IP.isIPv6`), a link-local one
/// with its zone too.
fn is_ipv6(text: &str) -> bool {
    if text.parse::<std::net::Ipv6Addr>().is_ok() {
        return true;
    }
    // `fe80::1%eth0`: a zone of letters and digits after a link-local address.
    match text.split_once('%') {
        Some((address, zone)) => {
            address.to_ascii_lowercase().starts_with("fe80:")
                && !zone.is_empty()
                && zone.bytes().all(|byte| byte.is_ascii_alphanumeric())
                && address.parse::<std::net::Ipv6Addr>().is_ok()
        }
        None => false,
    }
}

/// Whether `text` is an IP address (`IP.isIP`).
pub fn is_ip(text: &str) -> bool {
    is_ipv4(text) || is_ipv6(text)
}

/// Whether OneUptime takes `value` as a host (`Hostname.isValid`): an optional `userinfo@`, then
/// a bracketed or bare IPv6 address, or names of letters, digits, `_` and inner `-` of at most
/// 63 each, with an optional port.
pub fn is_valid_hostname(value: &str) -> bool {
    let authority = value.trim();
    if authority.is_empty() || authority.encode_utf16().count() > 512 {
        return false;
    }
    let host_and_port = match authority.rfind('@') {
        Some(at) => {
            let user_info = &authority[..at];
            if user_info
                .chars()
                .any(|c| matches!(c, '@' | '/' | '?' | '#' | '[' | ']') || c.is_whitespace())
            {
                return false;
            }
            &authority[at + 1..]
        }
        None => authority,
    };
    if host_and_port.is_empty() {
        return false;
    }
    let is_port = |port: &str| {
        (1..=5).contains(&port.len()) && port.bytes().all(|byte| byte.is_ascii_digit())
    };
    if let Some(bracketed) = host_and_port.strip_prefix('[') {
        let Some((address, rest)) = bracketed.split_once(']') else {
            return false;
        };
        let port_is_valid = rest.is_empty() || rest.strip_prefix(':').is_some_and(is_port);
        return port_is_valid
            && !address.is_empty()
            && address
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b':' || byte == b'.')
            && is_ipv6(address);
    }
    if host_and_port.matches(':').count() > 1 {
        return is_ipv6(host_and_port);
    }
    let (host, port) = host_and_port
        .split_once(':')
        .map_or((host_and_port, None), |(host, port)| (host, Some(port)));
    if port.is_some_and(|port| !is_port(port)) {
        return false;
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    !host.is_empty()
        && host.split('.').all(|label| {
            let bytes = label.as_bytes();
            (1..=63).contains(&bytes.len())
                && bytes
                    .iter()
                    .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// A host a Port or Ping monitor checks (`IP | Hostname`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostDestination {
    /// An IP address.
    Ip(String),
    /// A host name.
    Hostname(String),
}

impl HostDestination {
    /// As it was typed.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Ip(text) | Self::Hostname(text) => text,
        }
    }

    /// As a monitor's step keeps it.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Ip(ip) => json!({ "_type": "IP", "value": ip }),
            Self::Hostname(host) => json!({ "_type": "Hostname", "value": host }),
        }
    }
}

/// How a metric's threshold is compared (`MetricThresholdOperator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MetricOperator {
    /// Above it (the default).
    #[default]
    GreaterThan,
    /// At or above it.
    GreaterThanOrEqual,
    /// Below it.
    LessThan,
    /// At or below it.
    LessThanOrEqual,
}

impl MetricOperator {
    /// The operator a call names, without case; above the threshold when it names none
    /// (`readMetricOperator`).
    pub fn read(word: Option<&str>) -> Self {
        match word.map(str::to_lowercase).as_deref() {
            Some("greater_than_or_equal") => Self::GreaterThanOrEqual,
            Some("less_than") => Self::LessThan,
            Some("less_than_or_equal") => Self::LessThanOrEqual,
            _ => Self::GreaterThan,
        }
    }

    /// The filter that breaches it (`OPERATOR_TO_FILTER_TYPE`).
    fn filter_type(self) -> &'static str {
        match self {
            Self::GreaterThan => "Greater Than",
            Self::GreaterThanOrEqual => "Greater Than Or Equal To",
            Self::LessThan => "Less Than",
            Self::LessThanOrEqual => "Less Than Or Equal To",
        }
    }

    /// The filter that is back within it (`OPPOSITE_FILTER_TYPE`).
    fn opposite_filter_type(self) -> &'static str {
        match self {
            Self::GreaterThan => "Less Than Or Equal To",
            Self::GreaterThanOrEqual => "Less Than",
            Self::LessThan => "Greater Than Or Equal To",
            Self::LessThanOrEqual => "Greater Than",
        }
    }
}

/// What a monitor's step checks (`ParsedMonitorPlan`, by its kind).
#[derive(Debug, Clone, PartialEq)]
pub enum StepTarget {
    /// An SSL certificate.
    Ssl {
        /// The HTTPS address, as OneUptime writes it into a step.
        url: String,
        /// The days before expiry it warns, when said.
        warning_days: Option<i64>,
    },
    /// A TCP port.
    Port {
        /// The host.
        host: HostDestination,
        /// The port, from 1 to 65535.
        port: i64,
    },
    /// A ping.
    Ping {
        /// The host.
        host: HostDestination,
    },
    /// A metric.
    Metric {
        /// The metric's name.
        metric_name: String,
        /// The threshold, when there is one.
        threshold: Option<f64>,
        /// How the threshold is compared.
        operator: MetricOperator,
        /// The service it is scoped to.
        service_id: Option<Uuid>,
    },
    /// Matching logs.
    Log {
        /// The severities matched (`LogSeverity`).
        severities: Vec<&'static str>,
        /// The text a log's body contains.
        contains: Option<String>,
        /// The count above which it triggers.
        count_threshold: i64,
        /// The service it is scoped to.
        service_id: Option<Uuid>,
        /// The window read, in seconds.
        last_seconds: i64,
    },
}

/// The monitor a set of steps is built for.
#[derive(Debug, Clone, Copy)]
pub struct MonitorStepsPlan<'a> {
    /// Its type (`MonitorType`).
    pub monitor_type: &'static str,
    /// Its name, which its criteria say.
    pub monitor_name: &'a str,
    /// What it checks.
    pub target: &'a StepTarget,
    /// Whether a metric's or log's criteria open an incident, not an alert.
    pub open_incident: bool,
}

/// The steps of a new monitor, as `set_up_monitor` makes them (`buildMonitorStepsForPlan`):
/// Create Monitor's default step of its type, worded for the person, then what it checks - and
/// for a metric with a threshold, or a log filter, the criteria those need.
pub fn build_monitor_steps(
    plan: &MonitorStepsPlan<'_>,
    seeds: &WebsiteMonitorSeeds,
    words: &RecordWords,
) -> Value {
    let mut step = Map::new();
    step.insert("id".to_string(), json!(Uuid::new_v4().to_string()));
    let mut criteria = criteria_of(default_criteria(
        plan.monitor_type,
        plan.monitor_name,
        seeds,
        words,
    ));
    let name = plan.monitor_name;
    match plan.target {
        StepTarget::Ssl { url, warning_days } => {
            step.insert(
                "monitorDestination".to_string(),
                json!({ "_type": "URL", "value": url }),
            );
            if let Some(days) = warning_days {
                set_expiry_warning_days(&mut criteria, *days);
            }
        }
        StepTarget::Port { host, port } => {
            step.insert("monitorDestination".to_string(), host.to_json());
            step.insert(
                "monitorDestinationPort".to_string(),
                json!({ "_type": "Port", "value": port }),
            );
        }
        StepTarget::Ping { host } => {
            step.insert("monitorDestination".to_string(), host.to_json());
        }
        StepTarget::Metric {
            metric_name,
            threshold,
            operator,
            service_id,
        } => {
            step.insert(
                "metricMonitor".to_string(),
                json!({
                    "metricViewConfig": {
                        "queryConfigs": [{
                            "id": "a",
                            "metricAliasData": {
                                "metricVariable": "a",
                                "title": metric_name,
                                "legend": metric_name,
                            },
                            "metricQueryData": { "filterData": { "metricName": metric_name } },
                        }],
                        "formulaConfigs": [],
                    },
                    "rollingTime": "Past 5 Minutes",
                    "telemetryServiceIds": service_ids(*service_id),
                }),
            );
            if let Some(threshold) = threshold {
                let said = js_number_text(*threshold);
                let breached = format!("{name} threshold breached");
                criteria = trigger_and_recovery(
                    (
                        &breached,
                        &format!("Triggers when {metric_name} crosses {said}."),
                        metric_filter(operator.filter_type(), record_number(*threshold), Some("a")),
                    ),
                    (
                        &format!("{name} healthy"),
                        &format!("{metric_name} returned within threshold {said}."),
                        metric_filter(
                            operator.opposite_filter_type(),
                            record_number(*threshold),
                            Some("a"),
                        ),
                    ),
                    (
                        &breached,
                        &format!("{metric_name} crossed threshold {said}."),
                    ),
                    plan.open_incident,
                    seeds,
                );
            }
        }
        StepTarget::Log {
            severities,
            contains,
            count_threshold,
            service_id,
            last_seconds,
        } => {
            step.insert(
                "logMonitor".to_string(),
                json!({
                    "attributes": {},
                    "body": contains.clone().unwrap_or_default(),
                    "severityTexts": severities,
                    "telemetryServiceIds": service_ids(*service_id),
                    "entityKeys": [],
                    "lastXSecondsOfLogs": last_seconds,
                    "groupByAttributes": [],
                    "resolvedByAttributes": {},
                }),
            );
            let matched = format!("{name} matched logs");
            criteria = trigger_and_recovery(
                (
                    &matched,
                    &format!("Triggers when matching log count exceeds {count_threshold}."),
                    json!({ "checkOn": "Log Count", "filterType": "Greater Than", "value": count_threshold }),
                ),
                (
                    &format!("{name} healthy"),
                    &format!("Matching log count is at or below {count_threshold}."),
                    json!({ "checkOn": "Log Count", "filterType": "Less Than Or Equal To", "value": count_threshold }),
                ),
                (
                    &matched,
                    &format!("Matching log count exceeded {count_threshold}."),
                ),
                plan.open_incident,
                seeds,
            );
        }
    }
    step.insert("monitorCriteria".to_string(), criteria);
    step.insert("requestType".to_string(), json!("GET"));
    json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }],
            "defaultMonitorStatusId": seeds.operational_status_id.to_string(),
        }
    })
}

/// Sets the days of every "Expires In Days" filter of the criteria.
fn set_expiry_warning_days(criteria: &mut Value, days: i64) {
    let Some(instances) = criteria
        .pointer_mut("/value/monitorCriteriaInstanceArray")
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for instance in instances {
        let Some(filters) = instance
            .pointer_mut("/value/filters")
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for filter in filters {
            if filter.get("checkOn").and_then(Value::as_str) == Some("Expires In Days") {
                filter["value"] = json!(days);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The golden records Node's `buildWebsiteMonitor` made for these seeds, its ids left out.
    const NODE_WEBSITE_MONITORS: &str = include_str!("fixtures/node_website_monitors.json");

    /// The steps Node's `set_up_monitor` (`buildMonitorStepsForPlan`) made for these seeds, of
    /// every kind, with `MonitorSteps.getValidationError`'s verdict on each.
    const NODE_SETUP_MONITORS: &str = include_str!("fixtures/node_setup_monitors.json");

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
    fn a_monitor_of_every_kind_has_the_steps_node_made() -> TestResult {
        let expected: Value = serde_json::from_str(NODE_SETUP_MONITORS)?;
        let expected = expected.as_array().ok_or("an array of monitors")?;
        let service = Uuid::parse_str("55555555-5555-5555-5555-555555555555")?;
        let host = |text: &str| HostDestination::Hostname(text.to_string());
        let ip = |text: &str| HostDestination::Ip(text.to_string());
        let plans: Vec<(&str, &str, StepTarget, bool)> = vec![
            (
                "SSL Certificate",
                "example.com SSL",
                StepTarget::Ssl {
                    url: "https://example.com/".to_string(),
                    warning_days: Some(30),
                },
                false,
            ),
            (
                "Port",
                "db.internal:5432 Port",
                StepTarget::Port {
                    host: host("db.internal"),
                    port: 5432,
                },
                false,
            ),
            (
                "Port",
                "10.0.0.5:6379 Port",
                StepTarget::Port {
                    host: ip("10.0.0.5"),
                    port: 6379,
                },
                false,
            ),
            (
                "Ping",
                "1.1.1.1 Ping",
                StepTarget::Ping {
                    host: ip("1.1.1.1"),
                },
                false,
            ),
            (
                "Ping",
                "example.com Ping",
                StepTarget::Ping {
                    host: host("example.com"),
                },
                false,
            ),
            (
                "Metrics",
                "system.cpu.utilization Metric Monitor",
                StepTarget::Metric {
                    metric_name: "system.cpu.utilization".to_string(),
                    threshold: None,
                    operator: MetricOperator::GreaterThan,
                    service_id: None,
                },
                false,
            ),
            (
                "Metrics",
                "checkout (http.server.request.duration) Metric Monitor",
                StepTarget::Metric {
                    metric_name: "http.server.request.duration".to_string(),
                    threshold: Some(0.5),
                    operator: MetricOperator::GreaterThanOrEqual,
                    service_id: Some(service),
                },
                true,
            ),
            (
                "Metrics",
                "queue depth",
                StepTarget::Metric {
                    metric_name: "queue.depth".to_string(),
                    threshold: Some(10.0),
                    operator: MetricOperator::LessThan,
                    service_id: None,
                },
                false,
            ),
            (
                "Logs",
                "Error/Fatal Log Monitor",
                StepTarget::Log {
                    severities: vec!["Error", "Fatal"],
                    contains: None,
                    count_threshold: 0,
                    service_id: None,
                    last_seconds: 300,
                },
                false,
            ),
            (
                "Logs",
                "checkout Log Monitor",
                StepTarget::Log {
                    severities: vec!["Warning"],
                    contains: Some("timeout".to_string()),
                    count_threshold: 5,
                    service_id: Some(service),
                    last_seconds: 600,
                },
                true,
            ),
        ];
        assert_eq!(plans.len(), expected.len());
        for ((monitor_type, name, target, open_incident), node) in plans.iter().zip(expected) {
            assert_eq!(node["name"], *name);
            assert_eq!(node["monitorType"], *monitor_type);
            // Node's Create Monitor takes every one of them.
            assert_eq!(node["validationError"], Value::Null, "{name}");
            let made = build_monitor_steps(
                &MonitorStepsPlan {
                    monitor_type,
                    monitor_name: name,
                    target,
                    open_incident: *open_incident,
                },
                &seeds(),
                &RecordWords::for_language(Some("en")),
            );
            assert_eq!(
                without_ids(made),
                without_ids(node["monitorSteps"].clone()),
                "{name}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_number_is_written_as_javascript_writes_it() {
        assert_eq!(js_number_text(0.5), "0.5");
        assert_eq!(js_number_text(10.0), "10");
        assert_eq!(js_number_text(-3.25), "-3.25");
        assert_eq!(js_number_text(1e21), "1e+21");
        assert_eq!(js_number_text(1e-7), "1e-7");
        assert_eq!(js_number_text(0.1 + 0.2), "0.30000000000000004");
    }

    #[test]
    fn an_ip_and_a_host_are_read_as_oneuptime_reads_them() {
        for ip in [
            "1.1.1.1",
            "0.0.0.0",
            "255.255.255.255",
            "::1",
            "2001:db8::1",
            "fe80::1%eth0",
        ] {
            assert!(is_ip(ip), "{ip}");
        }
        for not_ip in [
            "01.1.1.1",
            "256.1.1.1",
            "1.1.1",
            "1.1.1.1.1",
            "example.com",
            "fe80::1%",
        ] {
            assert!(!is_ip(not_ip), "{not_ip}");
        }
        for host in [
            "db.internal",
            "example.com.",
            "example.com:8080",
            "user:token@example.com",
            "[::1]:8080",
            "my_host",
        ] {
            assert!(is_valid_hostname(host), "{host}");
        }
        for not_host in [
            "",
            "-bad.com",
            "bad-.com",
            "a b",
            "example.com:123456",
            "169.254.169.254/latest",
            "x@y@[::1",
            "example..com",
        ] {
            assert!(!is_valid_hostname(not_host), "{not_host}");
        }
    }

    #[test]
    fn a_port_monitor_made_for_a_german_reader_has_its_criteria_in_german() {
        let made = build_monitor_steps(
            &MonitorStepsPlan {
                monitor_type: "Port",
                monitor_name: "db",
                target: &StepTarget::Port {
                    host: HostDestination::Hostname("db".to_string()),
                    port: 5432,
                },
                open_incident: false,
            },
            &seeds(),
            &RecordWords::for_language(Some("de")),
        );
        let offline = &made["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]
            ["value"]["monitorCriteriaInstanceArray"][0]["value"];
        assert_eq!(offline["name"], "Prüfen, ob db offline ist");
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
