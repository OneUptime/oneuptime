//! Elastic Security's detection alerts (`ElasticSecurityConnector.ts`), by their own
//! `@timestamp`: when the rule ran that made them, which for an hourly rule is up to an hour after
//! what it matched.

mod client;

use crate::catalog::Provider;
use crate::redaction::redact_text;
use crate::transport::ConnectorTransport;
use crate::{
    iso, setting_text, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSample,
    ConnectorSettings, FetchOptions, FetchResult, FetchWindow, SecurityEventConnector, TestOptions,
    TestResult,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use client::{Hit, KibanaClient, MAX_PAGE_SIZE};
use ou_security::connector_normalizers::elastic_security as normalizer;
use ou_security::log_parsers::helpers::parse_event_time;
use ou_security::log_parsers::json::{stringify, JsValue};
use serde_json::json;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};
use url::Url;

const AUTHENTICATION: (&str, &str) = ("authentication", "Authenticate with Kibana");
const READ: (&str, &str) = ("read-permission", "Read detection alerts");
const AVAILABLE: (&str, &str) = ("detections-available", "Alerts available to import");

/// The most the ids left out of a search may take of it: Kibana takes a request of a megabyte,
/// and a proxy before it maybe less. About 7,800 alerts made in one moment.
const MAX_EXCLUDED_BYTES: usize = 512 * 1024;

/// The connector.
#[derive(Debug)]
pub struct ElasticSecurityConnector {
    transport: Arc<dyn ConnectorTransport>,
}

struct Settings {
    url: String,
    host: String,
    space: String,
    api_key: String,
}

impl Settings {
    fn read(settings: &ConnectorSettings) -> Result<Self, ConnectorError> {
        let definition = Provider::ElasticSecurity.definition();
        let refuse = |key: &str, why: &str| {
            Err(ConnectorError::new(format!(
                "{} {why}",
                definition.field_title(key)
            )))
        };
        let given = setting_text(&settings.config, "kibanaUrl");
        let space = setting_text(&settings.config, "space");
        let api_key = setting_text(&settings.secrets, "apiKey");
        if given.is_empty() {
            return refuse("kibanaUrl", "is required.");
        }
        let Ok(url) = Url::parse(&given) else {
            return refuse(
                "kibanaUrl",
                "must be an absolute URL such as https://kibana.example.com.",
            );
        };
        if !matches!(url.scheme(), "https" | "http") {
            return refuse("kibanaUrl", "must use https (or http).");
        }
        if url.query().is_some() || url.fragment().is_some() {
            return refuse("kibanaUrl", "must not contain a query string or fragment.");
        }
        let path: Vec<&str> = url.path().split('/').collect();
        if path
            .windows(2)
            .any(|parts| parts[0] == "s" && !parts[1].is_empty())
        {
            return refuse("kibanaUrl", &format!("must not include the /s/<space> prefix; put the space id in the {} field instead.", definition.field_title("space")));
        }
        if path.contains(&"api") {
            return refuse(
                "kibanaUrl",
                "must be the base URL Kibana is served from, without an /api path.",
            );
        }
        let is_id = |text: &str| {
            text.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        };
        if !is_id(&space) {
            return refuse("space", "must be a space id (letters, numbers, hyphens and underscores), not its display name.");
        }
        if api_key.is_empty() {
            return refuse("apiKey", "is required.");
        }
        let has_scheme = api_key
            .split_once(char::is_whitespace)
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("apikey"));
        if has_scheme {
            return refuse("apiKey", "must be pasted without the 'ApiKey' prefix.");
        }
        // The pair Elasticsearch shows beside it, which Kibana answers 401 without saying why.
        if api_key.contains(|c: char| c.is_whitespace() || c == ':') {
            return refuse("apiKey", "must be the base64 encoded value Kibana shows when the key is created (the 'encoded' field), not the raw id:api_key pair.");
        }
        Ok(Self {
            host: match (url.host_str(), url.port()) {
                (Some(host), Some(port)) => format!("{host}:{port}"),
                (Some(host), None) => host.to_owned(),
                _ => "Kibana".to_owned(),
            },
            url: given,
            space,
            api_key,
        })
    }

    fn client(
        &self,
        transport: &Arc<dyn ConnectorTransport>,
        timeout: StdDuration,
    ) -> KibanaClient {
        KibanaClient::new(
            &self.url,
            &self.space,
            self.api_key.clone(),
            Arc::clone(transport),
            timeout,
        )
    }
}

fn remediation(error: &ConnectorError, step: (&str, &str)) -> &'static str {
    match error.status() {
        Some(401) => "Create a new API key in Kibana (Stack Management > API keys) and paste its base64 encoded value with Update credentials. Keys can be given an expiry; an expired or invalidated key answers 401.",
        Some(403) => "Grant the API key's user (or its role descriptors) read and view_index_metadata on the .alerts-security.alerts-<space-id> index and the Kibana Security feature privilege that allows viewing alerts in this space, then test again.",
        Some(404) => "Check the Kibana URL and Kibana space. The URL must be the origin Kibana is served from (for example https://kibana.example.com or https://<deployment>.kb.<region>.cloud.es.io), and the space must be the space id, not its display name.",
        Some(429) => "Kibana or Elasticsearch is rate limiting. Wait and test again; consider a longer poll interval.",
        Some(500..) => "Kibana or Elasticsearch failed internally. Check the Kibana server logs and Elasticsearch cluster health, then test again.",
        _ if step == AUTHENTICATION => "OneUptime could not get a readable status document from Kibana. Check that the Kibana URL is reachable from the OneUptime API and worker processes (a private network needs a self-hosted OneUptime or a network path), uses the right scheme and port, and is not behind a login page or proxy that rewrites responses.",
        _ if step == READ => "Kibana answered the status request but not the detection engine search. Confirm Elastic Security is enabled in this space and that the API key can read detection alerts.",
        _ => "The alert count request failed after a successful read. Test again; if it persists, check the Kibana server logs for the signals search endpoint.",
    }
}

/// When an alert was made, as its document writes it.
#[derive(Clone)]
struct Moment {
    text: String,
    time: Option<DateTime<Utc>>,
}

impl Moment {
    fn of(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            time: parse_event_time(Some(&JsValue::String(text.to_owned()))),
        }
    }

    /// Whether both are the same moment, however each is written.
    fn is(&self, other: &Self) -> bool {
        match (self.time, other.time) {
            (Some(one), Some(other)) => one == other,
            _ => self.text == other.text,
        }
    }
}

#[async_trait]
impl SecurityEventConnector for ElasticSecurityConnector {
    fn validate_settings(&self, settings: &ConnectorSettings) -> Result<(), ConnectorError> {
        Settings::read(settings).map(|_| ())
    }

    async fn test_connection(
        &self,
        settings: &ConnectorSettings,
        options: &TestOptions,
    ) -> TestResult {
        match Settings::read(settings) {
            Ok(parsed) => {
                let client = parsed.client(&self.transport, options.request_timeout);
                checks_of(&client, &parsed.host).await.into()
            }
            Err(error) => {
                let why = "Skipped because the configuration is invalid.";
                vec![
                    check(
                        AUTHENTICATION,
                        CheckStatus::Fail,
                        Instant::now(),
                        error.message(),
                    )
                    .with_remediation(
                        "Correct the highlighted setting and test again. Nothing was contacted.",
                    ),
                    ConnectorCheck::skipped(READ.0, READ.1, why),
                    ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why),
                ]
                .into()
            }
        }
    }

    async fn fetch_events(
        &self,
        settings: &ConnectorSettings,
        window: FetchWindow,
        options: &FetchOptions,
    ) -> Result<FetchResult, ConnectorError> {
        let parsed = Settings::read(settings)?;
        let client = parsed.client(&self.transport, options.request_timeout);
        let mut result = FetchResult::default();
        let page_size = options.max_events.clamp(1, MAX_PAGE_SIZE);
        let until = iso(window.end);
        let mut from = Moment::of(&iso(window.start));
        // The alerts read that were made at `from`: the only ones the next page could have again,
        // as each starts where the one before it ended. A rule stamps every alert of one run
        // alike, so there can be more of them than a page holds.
        let mut read_at_from: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut latest: Option<DateTime<Utc>> = None;

        let stopped = loop {
            if client.request_count() >= options.max_requests {
                break Some(format!(
                    "Stopped after {} requests with alerts still unread from {}.",
                    options.max_requests, from.text
                ));
            }
            if json!(read_at_from).to_string().len() > MAX_EXCLUDED_BYTES {
                break Some(format!("{} alerts read so far share the creation time {}, more than one search request can exclude, so the rest of the alerts created at that instant were not read.", read_at_from.len(), from.text));
            }
            let page = client
                .alerts(&from.text, &until, page_size, &read_at_from)
                .await?;
            let before = result.fetched_count;
            let mut is_full = false;
            for hit in &page.hits {
                // An alert without an id is told by what it says. One read before only comes when
                // something on the way to Elasticsearch dropped what was left out.
                let key = if hit.id.is_empty() {
                    stringify(&JsValue::Object(hit.record.clone()))
                } else {
                    hit.id.clone()
                };
                if seen.contains(&key) {
                    continue;
                }
                if result.fetched_count >= options.max_events as u64 {
                    is_full = true;
                    break;
                }
                seen.insert(key);
                result.fetched_count += 1;
                latest = latest.max(Moment::of(&hit.timestamp).time);
                keep(hit, &mut result, options.sample_limit);
            }
            if is_full {
                break Some(format!(
                    "Stopped after collecting {} alerts; the window holds more.",
                    options.max_events
                ));
            }
            if page.hits.len() < page_size {
                break None;
            }
            let last = Moment::of(page.hits.last().map_or("", |hit| &hit.timestamp));
            if last.text.is_empty() {
                break Some("A full page of alerts ended with a document that has no @timestamp, so the window cannot be paged further.".to_owned());
            }
            if result.fetched_count == before {
                break Some(format!("A full page of alerts from {} contained only alerts already read, so the window cannot be paged further.", from.text));
            }
            if !last.is(&from) {
                read_at_from.clear();
            }
            for hit in &page.hits {
                let is_new = !hit.id.is_empty() && !read_at_from.contains(&hit.id);
                if is_new && Moment::of(&hit.timestamp).is(&last) {
                    read_at_from.push(hit.id.clone());
                }
            }
            from = last;
        };

        result.request_count = client.request_count();
        result.complete = stopped.is_none();
        if let Some(why) = stopped {
            // Every alert made before the last was read.
            result.resume_after = latest;
            result.warnings.push(why);
        }
        Ok(result)
    }
}

impl ElasticSecurityConnector {
    /// The connector, asking Kibana through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }
}

fn keep(hit: &Hit, result: &mut FetchResult, sample_limit: usize) {
    if !normalizer::is_recognized(&hit.record) {
        result.rejected_count += 1;
        return;
    }
    let event = normalizer::normalize(&hit.record);
    if result.samples.len() < sample_limit {
        let title = if event.rule_name.is_empty() {
            &event.message
        } else {
            &event.rule_name
        };
        result.samples.push(ConnectorSample {
            id: event.event_uid.clone(),
            title: title.clone(),
            severity: event.severity_name.clone(),
            created_time: Some(hit.timestamp.clone()).filter(|at| !at.is_empty()),
            event_time: Some(iso(event.time)),
            is_alert: None,
        });
    }
    result.events.push(event);
}

fn check(step: (&str, &str), status: CheckStatus, started: Instant, said: &str) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, status, started, said)
}

/// What a test calls the alert its probe found.
fn rule_of(hit: &Hit) -> String {
    if !normalizer::is_recognized(&hit.record) {
        return "unrecognized document".to_owned();
    }
    match normalizer::normalize(&hit.record).rule_name {
        none if none.is_empty() => "unnamed".to_owned(),
        name => redact_text(&name),
    }
}

/// Kibana's status, one alert read, and how many there are, each asked once the one before passed.
async fn checks_of(client: &KibanaClient, host: &str) -> Vec<ConnectorCheck> {
    let started = Instant::now();
    let failed = match client.status().await {
        Ok(status) if status.is_signed_in => {
            let level = if status.level.is_empty() {
                "unknown"
            } else {
                &status.level
            };
            let version = if status.version.is_empty() {
                String::new()
            } else {
                format!(" {}", status.version)
            };
            Ok(check(
                AUTHENTICATION,
                CheckStatus::Pass,
                started,
                &format!(
                    "Kibana{version} at {host} accepted the API key. Overall status: {level}."
                ),
            )
            .with_details(json!({
                "kibanaVersion": status.version,
                "level": status.level,
                "summary": status.summary,
            })))
        }
        Ok(status) => {
            let level = if status.level.is_empty() {
                "unknown"
            } else {
                &status.level
            };
            Err(check(AUTHENTICATION, CheckStatus::Fail, started, &format!("Kibana at {host} answered without authenticating the request: the status document was redacted to the overall level only ({level})."))
                .with_remediation("Kibana ignored the credential, which happens when anonymous access is enabled and the Authorization header was not applied. Confirm the API key was pasted as its base64 encoded value and that no proxy in front of Kibana strips the Authorization header.")
                .with_details(json!({ "level": status.level, "summary": status.summary })))
        }
        Err(error) => Err(
            check(AUTHENTICATION, CheckStatus::Fail, started, error.message())
                .with_remediation(remediation(&error, AUTHENTICATION)),
        ),
    };
    let mut checks = match failed {
        Ok(signed_in) => vec![signed_in],
        Err(failed) => {
            let why = "Skipped because authentication did not succeed.";
            return vec![
                failed,
                ConnectorCheck::skipped(READ.0, READ.1, why),
                ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why),
            ];
        }
    };

    let now = Utc::now();
    let last = |days: i64| FetchWindow {
        start: now - Duration::days(days),
        end: now,
    };
    let started = Instant::now();
    let day = last(1);
    match client.alerts(&iso(day.start), &iso(day.end), 1, &[]).await {
        Ok(page) => {
            let said = match page.hits.first() {
                Some(hit) => format!("The detection alerts index is readable; the one-record probe over the last 24 hours returned an alert from rule \"{}\".", rule_of(hit)),
                None => "The detection alerts index is readable. No alert was created in the last 24 hours.".to_owned(),
            };
            checks.push(check(READ, CheckStatus::Pass, started, &said));
        }
        Err(error) => {
            checks.push(
                check(READ, CheckStatus::Fail, started, error.message())
                    .with_remediation(remediation(&error, READ)),
            );
            let why = "Skipped because detection alerts could not be read.";
            checks.push(ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why));
            return checks;
        }
    }

    let started = Instant::now();
    let counted = async {
        Ok::<_, ConnectorError>((client.count(last(1)).await?, client.count(last(7)).await?))
    };
    checks.push(match counted.await {
        Ok((day, week)) => available(day, week, started),
        Err(error) => check(AVAILABLE, CheckStatus::Fail, started, error.message())
            .with_remediation(remediation(&error, AVAILABLE)),
    });
    checks
}

fn available(day: (u64, bool), week: (u64, bool), started: Instant) -> ConnectorCheck {
    let label = |(count, is_all): (u64, bool)| {
        let more = if is_all { "" } else { "+" };
        format!("{count}{more}")
    };
    let (in_a_day, in_a_week) = (label(day), label(week));
    let made = if day.0 == 0 && week.0 == 0 {
        check(AVAILABLE, CheckStatus::Warn, started, "No alerts were created in the last 7 days. Polling will import new alerts as Elastic Security creates them.")
            .with_remediation("If you expect alerts, check that detection rules are enabled in this Kibana space and that the space in the connection matches the one the rules run in (alerts are stored per space).")
    } else {
        let plural = if in_a_day == "1" { "" } else { "s" };
        check(AVAILABLE, CheckStatus::Pass, started, &format!("{in_a_day} alert{plural} created in the last 24 hours and {in_a_week} in the last 7 days."))
    };
    made.with_details(json!({
        "createdLast24h": day.0,
        "createdLast7d": week.0,
        "hasMoreLast24h": !day.1,
        "hasMoreLast7d": !week.1,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{answer, FakeApi};
    use ou_security::log_parsers::json::JsObject;
    use serde_json::Map;

    fn cfg(kibana_url: &str, space: &str, api_key: &str) -> ConnectorSettings {
        let mut config = Map::new();
        config.insert("kibanaUrl".into(), json!(kibana_url));
        config.insert("space".into(), json!(space));
        let mut secrets = Map::new();
        secrets.insert("apiKey".into(), json!(api_key));
        ConnectorSettings {
            provider: Provider::ElasticSecurity,
            config,
            secrets,
            alerting_only: false,
            blocking: None,
        }
    }

    #[test]
    fn settings_validation_and_remediation_cover_all_error_branches() {
        for bad in [
            cfg("", "", "key"),
            cfg("not a url", "", "key"),
            cfg("ftp://kibana.example.com", "", "key"),
            cfg("https://kibana.example.com?q=1", "", "key"),
            cfg("https://kibana.example.com/s/sec", "", "key"),
            cfg("https://kibana.example.com/api/status", "", "key"),
            cfg("https://kibana.example.com", "Bad Space!", "key"),
            cfg("https://kibana.example.com", "default", ""),
            cfg("https://kibana.example.com", "default", "ApiKey abc"),
            cfg("https://kibana.example.com", "default", "id:secret"),
        ] {
            assert!(Settings::read(&bad).is_err());
        }
        assert!(
            Settings::read(&cfg("https://kibana.example.com:5601", "sec_ops", "b64key")).is_ok()
        );

        for status in [Some(401), Some(403), Some(404), Some(429), Some(500), None] {
            let err = match status {
                Some(s) => ConnectorError::new("failed").with_status(s),
                None => ConnectorError::new("failed"),
            };
            assert!(!remediation(&err, AUTHENTICATION).is_empty());
            assert!(!remediation(&err, READ).is_empty());
            assert!(!remediation(&err, AVAILABLE).is_empty());
        }

        let bad_hit = Hit {
            id: String::new(),
            record: JsObject::new(),
            timestamp: String::new(),
        };
        assert_eq!(rule_of(&bad_hit), "unrecognized document");

        let zero = available((0, true), (0, true), Instant::now());
        assert_eq!(zero.status, CheckStatus::Warn);
        let one = available((1, false), (5, true), Instant::now());
        assert_eq!(one.status, CheckStatus::Pass);
        assert!(one.message.contains("1+ alerts"));
    }

    #[tokio::test]
    async fn test_connection_handles_unauthenticated_status_and_read_or_count_failures() {
        let api = FakeApi::new(|req, _| {
            if req.url.ends_with("/api/status") {
                return Ok(answer(
                    200,
                    &json!({ "status": { "overall": { "level": "available" } } }),
                ));
            }
            Ok(answer(500, &json!({ "message": "boom" })))
        });
        let conn = ElasticSecurityConnector::new(api);
        let res = conn
            .test_connection(
                &cfg("https://kibana.example.com", "", "validkey"),
                &TestOptions {
                    request_timeout: StdDuration::from_secs(5),
                    skip_availability: false,
                },
            )
            .await;
        assert_eq!(res.checks.len(), 3);
        assert_eq!(res.checks[0].status, CheckStatus::Fail);
        assert_eq!(res.checks[1].status, CheckStatus::Skip);
    }
}
