//! Splunk Enterprise Security's notable events, or whatever else the connection's Search selects
//! (`SplunkConnector.ts`), by `_time`: for a notable, when its correlation search made it, which
//! can be an hour after what it matched.

mod client;

use crate::catalog::Provider;
use crate::transport::ConnectorTransport;
use crate::{
    iso, setting_text, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSample,
    ConnectorSettings, FetchOptions, FetchResult, FetchWindow, SecurityEventConnector, TestOptions,
    TestResult,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use client::{Credentials, SplunkClient};
use ou_security::connector_normalizers::splunk as normalizer;
use ou_security::log_parsers::helpers::parse_event_time;
use ou_security::log_parsers::json::JsObject;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};
use url::Url;

const DEFAULT_SEARCH: &str = "index=notable";

const AUTHENTICATION: (&str, &str) = ("authentication", "Authenticate with Splunk");
const READ: (&str, &str) = ("read-permission", "Run the search on Splunk");
const AVAILABLE: (&str, &str) = ("detections-available", "Notable events available to import");

/// The connector.
#[derive(Debug)]
pub struct SplunkConnector {
    transport: Arc<dyn ConnectorTransport>,
}

struct Settings {
    url: String,
    search: String,
    /// The token when there is one, else the user and password.
    token: String,
    user: String,
    password: String,
}

/// A search head's address as people paste it, without its last slash
/// (`SplunkClient.normalizeBaseUrl`).
fn base_url(given: &str) -> Result<String, ConnectorError> {
    let refuse = |why: &str| {
        Err(ConnectorError::new(format!(
            "Splunk management URL must {why}"
        )))
    };
    let Ok(url) = Url::parse(given) else {
        return refuse("be a URL such as https://splunk.example.com:8089.");
    };
    if url.scheme() != "https" {
        return refuse("use https (the management port serves TLS by default).");
    }
    let has_more = url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some();
    if has_more {
        return refuse("not contain a query string, fragment or credentials.");
    }
    Ok(format!(
        "{}{}",
        url.origin().ascii_serialization(),
        url.path().trim_end_matches('/')
    ))
}

/// Whether `search` sets a time of its own, which would quietly be read in place of the window's.
fn sets_a_time(search: &str) -> bool {
    let search = search.to_lowercase();
    ["earliest", "latest"].iter().any(|word| {
        search.match_indices(word).any(|(at, word)| {
            // Alone, or as `index_earliest`.
            let before = search[..at].trim_end_matches("index_");
            let is_word = !before.ends_with(|last: char| last.is_alphanumeric() || last == '_');
            is_word && search[at + word.len()..].trim_start().starts_with('=')
        })
    })
}

/// The search as it goes after the `search` command the connector writes itself
/// (`normalizeSearchString`).
fn filter_of(given: &str) -> Result<String, ConnectorError> {
    let given = if given.is_empty() {
        DEFAULT_SEARCH
    } else {
        given
    };
    let filter = match given.get(..6) {
        Some(word)
            if word.eq_ignore_ascii_case("search")
                && given[6..].starts_with(char::is_whitespace) =>
        {
            given[6..].trim()
        }
        _ => given,
    };
    if filter.is_empty() || filter.starts_with('|') {
        return Err(ConnectorError::new("Search must be a filter such as index=notable; it cannot start with a pipe or a generating command."));
    }
    if sets_a_time(filter) {
        return Err(ConnectorError::new(
            "Search must not contain earliest or latest; the connector sets the time range itself.",
        ));
    }
    Ok(filter.to_owned())
}

impl Settings {
    fn read(settings: &ConnectorSettings) -> Result<Self, ConnectorError> {
        let definition = Provider::SplunkEnterpriseSecurity.definition();
        let title = |key: &str| definition.field_title(key);
        let given = setting_text(&settings.config, "url");
        if given.is_empty() {
            return Err(ConnectorError::new(format!(
                "{} is required.",
                title("url")
            )));
        }
        let read = Self {
            url: base_url(&given)?,
            search: filter_of(&setting_text(&settings.config, "searchString"))?,
            token: setting_text(&settings.secrets, "apiToken"),
            user: setting_text(&settings.config, "username"),
            password: setting_text(&settings.secrets, "password"),
        };
        let (token, user, password) = (title("apiToken"), title("username"), title("password"));
        let missing = match (
            read.token.is_empty(),
            read.user.is_empty(),
            read.password.is_empty(),
        ) {
            (true, true, true) => format!("Provide an {token}, or a {user} and {password}."),
            (true, true, false) => format!("{user} is required when a {password} is set."),
            (true, false, true) => {
                format!("{password} is required when a {user} is set and no {token} is given.")
            }
            _ => return Ok(read),
        };
        Err(ConnectorError::new(missing))
    }

    fn client(
        &self,
        transport: &Arc<dyn ConnectorTransport>,
        timeout: StdDuration,
    ) -> SplunkClient {
        let credentials = if self.token.is_empty() {
            Credentials::User {
                name: self.user.clone(),
                password: self.password.clone(),
            }
        } else {
            Credentials::Token(self.token.clone())
        };
        SplunkClient::new(
            self.url.clone(),
            credentials,
            self.search.clone(),
            Arc::clone(transport),
            timeout,
        )
    }
}

fn sign_in_remediation(error: &ConnectorError) -> &'static str {
    let says = |words: &str| error.message().contains(words);
    if error.status() == Some(401) {
        "Create a new authentication token in Splunk (Settings > Tokens > New Token) for a user whose role can search the notable index, confirm token authentication is enabled on the search head, and update the connection's credentials. For username and password, check both against Splunk Web."
    } else if error.status() == Some(404)
        || says("not newline-delimited JSON")
        || says("non-JSON body")
    {
        "Point the Splunk management URL at the search head's management port (usually https://<host>:8089) with no path. Splunk Web on port 8000 does not serve the REST API."
    } else if says("did not complete") {
        "Splunk did not answer in time or could not be reached. Check that the OneUptime API and worker processes can open a connection to the management port, that the certificate is trusted, and — for OneUptime Cloud — that the search head is reachable from the internet (private addresses are refused)."
    } else {
        "Read the message prefix to see which step failed, then follow the troubleshooting section of the Splunk Enterprise Security integration docs."
    }
}

fn search_remediation(error: &ConnectorError) -> &'static str {
    match error.status() {
        Some(403) => "Give the token's user a role with the search capability and read access to the searched index (srchIndexesAllowed includes notable, or the role inherits ess_analyst / ess_user in Splunk Enterprise Security).",
        Some(401) => "Splunk stopped accepting the credentials between the first request and the search. The token may have just expired; create a new one and update the connection's credentials.",
        Some(429) => "Splunk is throttling this user. Wait and test again; scheduled polls retry automatically.",
        status if status == Some(400) || error.message().contains("rejected by Splunk") => "Fix the Search setting: it must be a filter such as index=notable without earliest, latest or a leading pipe. Run the same SPL in Splunk Web to see the parser's error.",
        None if error.message().contains("did not complete") => "Splunk did not answer in time. A search over the notable index that takes longer than the request timeout is usually a search head under load or a Search that scans a large index; narrow the Search.",
        _ => sign_in_remediation(error),
    }
}

/// When the last row read was made. The rows come in order, one without a time after the rest; a
/// time past the window's end says they did not, and then nothing says what was read.
fn last_time(rows: &[JsObject], window: FetchWindow) -> Option<DateTime<Utc>> {
    rows.iter()
        .rev()
        .find_map(|row| parse_event_time(row.get("_time")))
        .filter(|at| *at <= window.end)
}

#[async_trait]
impl SecurityEventConnector for SplunkConnector {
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
                checks_of(&client, &parsed).await.into()
            }
            Err(error) => vec![check(
                AUTHENTICATION,
                CheckStatus::Fail,
                Instant::now(),
                error.message(),
            )
            .with_remediation(
                "Correct the highlighted setting and test again. Nothing was contacted.",
            )]
            .into(),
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
        if options.max_requests < 1 {
            result.warnings.push(
                "The request budget for this run is zero, so the window was not read.".to_owned(),
            );
            return Ok(result);
        }
        let exported = client.export(window, options.max_events, true).await?;
        let read = exported.rows.len();
        result.complete = !exported.is_cut;
        result.fetched_count = read as u64;
        result.request_count = client.request_count();
        if exported.is_cut {
            result.resume_after = last_time(&exported.rows, window);
            result.warnings.push(match result.resume_after {
                Some(at) => format!("Stopped after collecting {read} records; the window holds more. Records are read oldest first, and the last one read was created at {}, where the next poll can resume.", iso(at)),
                None => format!("Stopped after collecting {read} records; the window holds more, and no record read carried a _time to resume from."),
            });
        }
        if client.is_old() {
            result.warnings.push("Splunk answered 404 for search/v2/jobs/export, so the deprecated search/jobs/export endpoint was used. Upgrade the search head to Splunk 9.0.1 or later; the v1 endpoint is disabled in current releases.".to_owned());
        }
        for row in &exported.rows {
            if !normalizer::is_recognized(row) {
                result.rejected_count += 1;
                continue;
            }
            let event = normalizer::normalize(row);
            if result.samples.len() < options.sample_limit {
                // What a search carries over of the event it matched is the nearest to when that
                // happened.
                let happened = parse_event_time(row.get("orig_time")).unwrap_or(event.time);
                result.samples.push(ConnectorSample {
                    id: event.event_uid.clone(),
                    title: event.message.clone(),
                    severity: event.severity_name.clone(),
                    created_time: Some(iso(event.time)),
                    event_time: Some(iso(happened)),
                    is_alert: None,
                });
            }
            result.events.push(event);
        }
        Ok(result)
    }
}

impl SplunkConnector {
    /// The connector, asking Splunk through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }
}

fn check(step: (&str, &str), status: CheckStatus, started: Instant, said: &str) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, status, started, said)
}

/// Who the credentials are, one row of the search, and how many it finds, each asked once the one
/// before passed.
async fn checks_of(client: &SplunkClient, parsed: &Settings) -> Vec<ConnectorCheck> {
    let started = Instant::now();
    let mut checks = match client.context().await {
        Ok(context) => {
            let user = if context.user.is_empty() {
                "(unknown)"
            } else {
                &context.user
            };
            let roles = if context.roles.is_empty() {
                "no roles reported".to_owned()
            } else {
                context.roles.join(", ")
            };
            let with = if parsed.token.is_empty() {
                "username and password"
            } else {
                "authentication token"
            };
            let has_search = context.capabilities.iter().any(|one| one == "search");
            vec![check(
                AUTHENTICATION,
                CheckStatus::Pass,
                started,
                &format!("Splunk accepted the {with} as user {user} with roles: {roles}."),
            )
            .with_details(json!({
                "username": context.user,
                "roles": context.roles,
                "hasSearchCapability": has_search,
            }))]
        }
        Err(error) => {
            let why = "Skipped because authentication failed.";
            return vec![
                check(AUTHENTICATION, CheckStatus::Fail, started, error.message())
                    .with_remediation(sign_in_remediation(&error)),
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
    match client.export(last(1), 1, false).await {
        Ok(probe) => {
            let (endpoint, version) = if client.is_old() {
                ("deprecated search/jobs/export", "v1")
            } else {
                ("search/v2/jobs/export", "v2")
            };
            let (count, plural) = (
                probe.rows.len(),
                if probe.rows.len() == 1 { "" } else { "s" },
            );
            checks.push(
                check(READ, CheckStatus::Pass, started, &format!("Splunk ran \"{}\" through the {endpoint} endpoint ({count} record{plural} returned for a one-record probe over the last 24 hours).", parsed.search))
                    .with_details(json!({ "apiVersion": version })),
            );
        }
        Err(error) => {
            checks.push(
                check(READ, CheckStatus::Fail, started, error.message())
                    .with_remediation(search_remediation(&error)),
            );
            let why = "Skipped because the search check failed.";
            checks.push(ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why));
            return checks;
        }
    }

    let started = Instant::now();
    let counted = async {
        Ok::<_, ConnectorError>((client.count(last(1)).await?, client.count(last(7)).await?))
    };
    checks.push(match counted.await {
        Ok((day, week)) => {
            let made = if day == 0 && week == 0 {
                check(AVAILABLE, CheckStatus::Warn, started, &format!("No records matched \"{}\" in the last 7 days. Polling will import new notable events as Splunk creates them.", parsed.search))
                    .with_remediation("Confirm in Splunk that the search returns results over the last 7 days (Incident Review for notable events). A search head where Enterprise Security has not created notables produces none; check that the correlation searches are enabled and that the user's role can read the searched index.")
            } else {
                let plural = if day == 1 { "" } else { "s" };
                check(AVAILABLE, CheckStatus::Pass, started, &format!("{day} record{plural} created in the last 24 hours and {week} in the last 7 days."))
            };
            made.with_details(json!({
                "createdLast24h": day,
                "createdLast7d": week,
                "hasMoreLast24h": false,
                "hasMoreLast7d": false,
            }))
        }
        Err(error) => check(AVAILABLE, CheckStatus::Fail, started, error.message())
            .with_remediation(search_remediation(&error)),
    });
    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_is_a_filter_without_a_time_of_its_own() {
        for (given, filter) in [
            ("", "index=notable"),
            ("index=notable severity=high", "index=notable severity=high"),
            ("Search  index=notable", "index=notable"),
            ("searchable=yes", "searchable=yes"),
            // A word that only holds one.
            (
                "field_latest_version=3 index=a",
                "field_latest_version=3 index=a",
            ),
        ] {
            assert_eq!(filter_of(given).ok().as_deref(), Some(filter), "{given}");
        }
        for (given, why) in [
            ("| tstats count", "cannot start with a pipe"),
            ("search | tstats count", "cannot start with a pipe"),
            (
                "index=notable earliest=-1d",
                "must not contain earliest or latest",
            ),
            (
                "index=notable LATEST = now",
                "must not contain earliest or latest",
            ),
            (
                "_index_earliest=-1d index_earliest=-1d",
                "must not contain earliest or latest",
            ),
        ] {
            let refused = filter_of(given).err().map(|error| error.to_string());
            assert!(refused.is_some_and(|said| said.contains(why)), "{given}");
        }
    }

    #[test]
    fn an_address_is_the_management_port_s_alone() {
        for (given, url) in [
            (
                "https://Splunk.example.com:8089/",
                "https://splunk.example.com:8089",
            ),
            (
                "https://splunk.example.com/mgmt//",
                "https://splunk.example.com/mgmt",
            ),
        ] {
            assert_eq!(base_url(given).ok().as_deref(), Some(url));
        }
        for (given, why) in [
            ("splunk.example.com", "must be a URL"),
            ("http://splunk.example.com:8089", "must use https"),
            (
                "https://splunk.example.com:8089/?x=1",
                "must not contain a query string",
            ),
            (
                "https://admin:changeme@splunk.example.com:8089",
                "must not contain a query string",
            ),
        ] {
            let refused = base_url(given).err().map(|error| error.to_string());
            assert!(refused.is_some_and(|said| said.contains(why)), "{given}");
        }
    }

    #[test]
    fn splunk_settings_and_remediations_cover_all_branches() {
        for (url, tok, user, pass) in [
            ("", "", "", ""),
            ("https://splunk.example.com:8089", "", "", ""),
            ("https://splunk.example.com:8089", "", "", "pw"),
            ("https://splunk.example.com:8089", "", "alice", ""),
        ] {
            let mut config = serde_json::Map::new();
            config.insert("url".into(), json!(url));
            config.insert("username".into(), json!(user));
            let mut secrets = serde_json::Map::new();
            secrets.insert("apiToken".into(), json!(tok));
            secrets.insert("password".into(), json!(pass));
            let s = ConnectorSettings {
                provider: Provider::SplunkEnterpriseSecurity,
                config,
                secrets,
                alerting_only: false,
                blocking: None,
            };
            assert!(Settings::read(&s).is_err());
        }
        for err in [
            ConnectorError::new("a").with_status(401),
            ConnectorError::new("a").with_status(403),
            ConnectorError::new("a").with_status(404),
            ConnectorError::new("a").with_status(429),
            ConnectorError::new("a").with_status(400),
            ConnectorError::new("rejected by Splunk"),
            ConnectorError::new("did not complete"),
            ConnectorError::new("non-JSON body"),
            ConnectorError::new("other"),
        ] {
            assert!(!sign_in_remediation(&err).is_empty());
            assert!(!search_remediation(&err).is_empty());
        }
    }
}
