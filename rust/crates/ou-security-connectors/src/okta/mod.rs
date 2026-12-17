//! Okta's System Log (`OktaConnector.ts`): sign-ins, MFA, account, group and policy events, read
//! by when they were published.
//!
//! A bounded request is ordered by `published`, so when a bound stops a fetch, everything
//! published before the last event read has been read: that is where the next poll goes on from.

mod client;

pub use client::{default_event_filter, LogCount, LogPage, LogQuery, OktaClient, MAX_PAGE_SIZE};

use crate::catalog::Provider;
use crate::transport::ConnectorTransport;
use crate::{
    iso, setting_text, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSample,
    ConnectorSettings, FetchOptions, FetchResult, FetchWindow, SecurityEventConnector, TestOptions,
    TestResult,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_security::connector_normalizers::okta as normalizer;
use ou_security::log_parsers::js::{is_js_whitespace, js_date_parse, js_len, js_trim};
use ou_security::log_parsers::json::{js_to_string, stringify, JsObject, JsValue};
use serde_json::json;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;
use url::Url;

const MAX_FILTER_LENGTH: usize = 2000;

const AUTHENTICATION: (&str, &str) = ("authentication", "Authenticate with Okta");
const READ: (&str, &str) = ("read-permission", "Read System Log events");
const AVAILABLE: (&str, &str) = ("detections-available", "Events available to import");

/// The connector.
#[derive(Debug)]
pub struct OktaConnector {
    transport: Arc<dyn ConnectorTransport>,
}

struct Settings {
    org_url: Url,
    filter: String,
    api_token: String,
}

/// Whether `host` is the Admin Console's (`acme-admin.okta.com`), which is not the API's: an
/// address pasted from it answers with a redirect or a 404, and neither says why.
fn is_admin_host(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    match labels.as_slice() {
        [.., org, domain, tld] if !domain.is_empty() && !tld.is_empty() => {
            org.to_lowercase().ends_with("-admin")
        }
        _ => false,
    }
}

/// Whether a filter names `published` on its own: Okta refuses one that does, and the connector
/// sets the time itself.
fn filters_on_published(filter: &str) -> bool {
    let lower = filter.to_ascii_lowercase();
    lower.match_indices("published").any(|(at, word)| {
        let follows_a_name = lower[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'));
        let mut rest = lower[at + word.len()..]
            .trim_start_matches(is_js_whitespace)
            .chars();
        let is_letter = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphabetic());
        !follows_a_name
            && is_letter(rest.next())
            && is_letter(rest.next())
            && rest.next().is_some_and(is_js_whitespace)
    })
}

impl Settings {
    fn read(settings: &ConnectorSettings) -> Result<Self, ConnectorError> {
        let definition = Provider::OktaSystemLog.definition();
        let org_url = setting_text(&settings.config, "orgUrl");
        let filter = setting_text(&settings.config, "filter");
        let api_token = setting_text(&settings.secrets, "apiToken");
        let refuse = |key: &str, why: &str| {
            Err(ConnectorError::new(format!(
                "{} {why}",
                definition.field_title(key)
            )))
        };
        if org_url.is_empty() {
            return refuse("orgUrl", "is required.");
        }
        let Ok(url) = Url::parse(&org_url) else {
            return refuse(
                "orgUrl",
                "must be an absolute URL such as https://acme.okta.com.",
            );
        };
        // An organization is only ever served over TLS: an http address would be sent the token in
        // clear text, whatever answers there.
        if url.scheme() != "https" {
            return refuse("orgUrl", "must use https.");
        }
        let has = |part: Option<&str>| part.is_some_and(|part| !part.is_empty());
        if has(url.query()) || has(url.fragment()) {
            return refuse("orgUrl", "must not contain a query string or fragment.");
        }
        if !matches!(url.path(), "" | "/") {
            return refuse("orgUrl", "must be the org's base URL without a path (for example https://acme.okta.com, not https://acme.okta.com/api/v1/logs).");
        }
        if url.host_str().is_some_and(is_admin_host) {
            return refuse("orgUrl", "must be the org URL users sign in to (for example https://acme.okta.com), not the Admin Console's -admin URL.");
        }
        if js_len(&filter) > MAX_FILTER_LENGTH {
            return refuse(
                "filter",
                &format!("must be at most {MAX_FILTER_LENGTH} characters."),
            );
        }
        if filter
            .chars()
            .any(|c| (c as u32) < 0x20 || c as u32 == 0x7f)
        {
            return refuse("filter", "must be a single-line filter expression.");
        }
        if filters_on_published(&filter) {
            return refuse("filter", "must not filter on the published attribute; the connector sets the time range itself.");
        }
        if api_token.is_empty() {
            return refuse("apiToken", "is required.");
        }
        let scheme = api_token.get(..4).unwrap_or("");
        let after = api_token.get(4..).and_then(|rest| rest.chars().next());
        if scheme.eq_ignore_ascii_case("ssws") && after.is_some_and(is_js_whitespace) {
            return refuse("apiToken", "must be pasted without the 'SSWS' prefix.");
        }
        if api_token.chars().any(is_js_whitespace) {
            return refuse("apiToken", "must be the token value alone, without spaces.");
        }
        let mut org_url = url;
        org_url.set_query(None);
        org_url.set_fragment(None);
        Ok(Self {
            org_url,
            filter: if filter.is_empty() {
                default_event_filter()
            } else {
                filter
            },
            api_token,
        })
    }
}

/// A scalar as text; nothing for anything else.
fn text_at(event: &JsObject, key: &str) -> String {
    match event.get(key) {
        None | Some(JsValue::Null | JsValue::Object(_) | JsValue::Array(_)) => String::new(),
        Some(scalar) => js_to_string(scalar),
    }
}

fn published_at(event: &JsObject) -> Option<DateTime<Utc>> {
    js_date_parse(js_trim(&text_at(event, "published")))
}

/// How far a read that stopped got.
fn how_far(last_published: Option<DateTime<Utc>>) -> String {
    match last_published {
        Some(at) => format!("The last event read was published at {}.", iso(at)),
        None => "No event read carried a readable published time, so no resume point is reported."
            .to_owned(),
    }
}

fn collect(event: &JsObject, result: &mut FetchResult, sample_limit: usize) {
    if !normalizer::is_recognized(event) {
        result.rejected_count += 1;
        return;
    }
    let normalized = normalizer::normalize(event);
    if result.samples.len() < sample_limit {
        let published = text_at(event, "published");
        result.samples.push(ConnectorSample {
            id: normalized.event_uid.clone(),
            title: normalized.message.clone(),
            severity: normalized.severity_name.clone(),
            created_time: (!published.is_empty()).then_some(published),
            event_time: Some(iso(normalized.time)),
            is_alert: None,
        });
    }
    result.events.push(normalized);
}

fn count_label(count: LogCount) -> String {
    if count.has_more {
        format!("{}+", count.count)
    } else {
        count.count.to_string()
    }
}

/// What to do about a check that failed, by the status Okta answered - or, with none, by what was
/// asked: the address does not reach Okta at all (`remediationFor`).
fn remediation_for(error: &ConnectorError, step: (&str, &str)) -> &'static str {
    match error.status() {
        Some(400) if step == AUTHENTICATION => "Okta rejected the probe request. Check the Okta organization URL points at an Okta org and test again.",
        Some(400) => "Okta rejected the request parameters, which after a successful authentication almost always means the Event filter is not a valid System Log filter expression. Compare it with the examples in the Okta System Log documentation (operators eq, ne, co, sw, ew, pr, gt, ge, lt, le joined with and/or, string values in double quotes, no published attribute), or clear it to use the default event families.",
        Some(401) => "Create a new API token in the Okta Admin Console (Security > API > Tokens) as a Read-only Administrator and paste it with Update credentials. SSWS tokens expire after 30 days without use and are deprovisioned when their creator is deactivated.",
        Some(403) => "The token's admin cannot read the System Log. Create the token as a Read-only Administrator or Super Administrator (API tokens inherit the privileges of the admin who created them), and if the token has a network zone restriction, allow the addresses OneUptime calls from.",
        Some(404) => "Check the Okta organization URL. It must be the org's base URL such as https://acme.okta.com or https://acme.oktapreview.com, without a path, and not the -admin URL of the Admin Console.",
        Some(429) => "Okta is rate limiting this token. Wait for the limit to reset and test again; raise the token's rate limit percentage in the Admin Console (Security > API > Tokens) or use a longer poll interval.",
        Some(500..) => "Okta failed internally or the query timed out on Okta's side. Test again; if it persists, check status.okta.com.",
        _ if step == AUTHENTICATION => "OneUptime could not get an answer from Okta. Check that the Okta organization URL is reachable from the OneUptime API and worker processes, uses https, and is not behind a proxy that rewrites responses.",
        _ if step == READ => "Okta answered the probe but not the filtered read over the last 24 hours. Test again; if it persists, simplify the Event filter.",
        _ => "The event count request failed after a successful read. Test again; if it persists, the org may be rate limiting the token.",
    }
}

fn failed(step: (&str, &str), started: Instant, error: &ConnectorError) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, CheckStatus::Fail, started, error.message())
        .with_remediation(remediation_for(error, step))
}

#[async_trait]
impl SecurityEventConnector for OktaConnector {
    fn validate_settings(&self, settings: &ConnectorSettings) -> Result<(), ConnectorError> {
        Settings::read(settings).map(|_| ())
    }

    /// Three checks, each asked only once the one before it passed: a report names one cause, not
    /// three symptoms of it.
    async fn test_connection(
        &self,
        settings: &ConnectorSettings,
        options: &TestOptions,
    ) -> TestResult {
        let started = Instant::now();
        let parsed = match Settings::read(settings) {
            Ok(parsed) => parsed,
            Err(error) => {
                let why = "Skipped because the configuration is invalid.";
                return vec![
                    ConnectorCheck::new(
                        AUTHENTICATION.0,
                        AUTHENTICATION.1,
                        CheckStatus::Fail,
                        started,
                        error.message(),
                    )
                    .with_remediation(
                        "Correct the highlighted setting and test again. Nothing was contacted.",
                    ),
                    ConnectorCheck::skipped(READ.0, READ.1, why),
                    ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why),
                ]
                .into();
            }
        };
        let uses_default_filter = setting_text(&settings.config, "filter").is_empty();
        let host = client::host_of(&parsed.org_url);
        let okta = self.client(&parsed, options.request_timeout);
        let mut checks = Vec::new();

        match okta.probe().await {
            Ok(page) => checks.push(
                ConnectorCheck::new(
                    AUTHENTICATION.0,
                    AUTHENTICATION.1,
                    CheckStatus::Pass,
                    started,
                    format!("Okta at {host} accepted the API token for the System Log."),
                )
                .with_details(json!({ "probeReturnedEvents": page.events.len() })),
            ),
            Err(error) => {
                let why = "Skipped because authentication did not succeed.";
                return vec![
                    failed(AUTHENTICATION, started, &error),
                    ConnectorCheck::skipped(READ.0, READ.1, why),
                    ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why),
                ]
                .into();
            }
        }

        let now = Utc::now();
        let (until, day_ago, week_ago) = (
            iso(now),
            iso(now - Duration::days(1)),
            iso(now - Duration::days(7)),
        );

        // Through the filter a poll uses, so a wrong one fails here and not on the first poll.
        let started = Instant::now();
        let read = okta
            .list(LogQuery {
                since: &day_ago,
                until: &until,
                limit: 1,
                filter: &parsed.filter,
            })
            .await;
        match read {
            Ok(page) => {
                let through = if uses_default_filter {
                    "the default event filter"
                } else {
                    "the connection's Event filter"
                };
                let message = match page.events.first() {
                    Some(event) => format!(
                        "The System Log is readable through {through}; the one-record probe over the last 24 hours returned a \"{}\" event.",
                        describe(event)
                    ),
                    None => format!("The System Log is readable through {through}. No matching event was published in the last 24 hours."),
                };
                checks.push(
                    ConnectorCheck::new(READ.0, READ.1, CheckStatus::Pass, started, message)
                        .with_details(json!({ "usingDefaultFilter": uses_default_filter })),
                );
            }
            Err(error) => {
                checks.push(failed(READ, started, &error));
                checks.push(ConnectorCheck::skipped(
                    AVAILABLE.0,
                    AVAILABLE.1,
                    "Skipped because System Log events could not be read.",
                ));
                return checks.into();
            }
        }

        let started = Instant::now();
        let counted = async {
            Ok::<_, ConnectorError>((
                okta.count(&day_ago, &until, &parsed.filter).await?,
                okta.count(&week_ago, &until, &parsed.filter).await?,
            ))
        };
        checks.push(match counted.await {
            Ok((day, week)) => available(day, week, uses_default_filter, started),
            Err(error) => failed(AVAILABLE, started, &error),
        });
        checks.into()
    }

    async fn fetch_events(
        &self,
        settings: &ConnectorSettings,
        window: FetchWindow,
        options: &FetchOptions,
    ) -> Result<FetchResult, ConnectorError> {
        let parsed = Settings::read(settings)?;
        let okta = self.client(&parsed, options.request_timeout);
        let mut result = FetchResult {
            complete: true,
            ..FetchResult::default()
        };
        let (since, until) = (iso(window.start), iso(window.end));
        let mut seen: HashSet<String> = HashSet::new();
        let mut next_url: Option<String> = None;
        // Of the last event read, recognized or not: how far the read got.
        let mut last_published: Option<DateTime<Utc>> = None;

        loop {
            if result.request_count >= options.max_requests {
                result.complete = false;
                result.resume_after = last_published;
                result.warnings.push(format!(
                    "Stopped after {} requests with events still unread in the window {since} to {until}. {}",
                    options.max_requests,
                    how_far(last_published)
                ));
                break;
            }
            let page = match &next_url {
                Some(url) => okta.next(url).await?,
                None => {
                    okta.list(LogQuery {
                        since: &since,
                        until: &until,
                        limit: options.max_events.clamp(1, MAX_PAGE_SIZE),
                        filter: &parsed.filter,
                    })
                    .await?
                }
            };
            result.request_count += 1;

            let mut reached_the_most = false;
            for event in &page.events {
                // An event without an id is known by what it says, so a copy of it on a later page
                // is still the same event.
                let uuid = text_at(event, "uuid");
                let key = if uuid.is_empty() {
                    stringify(&JsValue::Object(event.clone()))
                } else {
                    uuid
                };
                if seen.contains(&key) {
                    continue;
                }
                if result.fetched_count >= options.max_events as u64 {
                    reached_the_most = true;
                    break;
                }
                seen.insert(key);
                result.fetched_count += 1;
                last_published = published_at(event).or(last_published);
                collect(event, &mut result, options.sample_limit);
            }
            if reached_the_most {
                result.complete = false;
                result.resume_after = last_published;
                result.warnings.push(format!(
                    "Stopped after collecting {} events; the window holds more. {}",
                    options.max_events,
                    how_far(last_published)
                ));
                break;
            }
            // The last page names no next one, and an empty page is the end too, as Okta says.
            match page.next_url {
                Some(url) if !page.events.is_empty() => next_url = Some(url),
                _ => break,
            }
        }
        Ok(result)
    }
}

impl OktaConnector {
    /// The connector, asking Okta through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }

    fn client(&self, parsed: &Settings, timeout: std::time::Duration) -> OktaClient {
        OktaClient::new(
            parsed.org_url.clone(),
            parsed.api_token.clone(),
            Arc::clone(&self.transport),
            timeout,
        )
    }
}

/// An event's type, for the check that read one.
fn describe(event: &JsObject) -> String {
    if !normalizer::is_recognized(event) {
        return "unrecognized record".to_owned();
    }
    text_at(event, "eventType")
}

fn available(
    day: LogCount,
    week: LogCount,
    uses_default_filter: bool,
    started: Instant,
) -> ConnectorCheck {
    let is_empty = day.count == 0 && week.count == 0;
    let (status, message) = if is_empty {
        (
            CheckStatus::Warn,
            "No matching events were published in the last 7 days. Polling will import new events as Okta publishes them.".to_owned(),
        )
    } else {
        let label = count_label(day);
        let plural = if label == "1" { "" } else { "s" };
        (
            CheckStatus::Pass,
            format!(
                "{label} event{plural} published in the last 24 hours and {} in the last 7 days.",
                count_label(week)
            ),
        )
    };
    let check = ConnectorCheck::new(AVAILABLE.0, AVAILABLE.1, status, started, message)
        .with_details(json!({
            "createdLast24h": day.count,
            "createdLast7d": week.count,
            "hasMoreLast24h": day.has_more,
            "hasMoreLast7d": week.has_more,
            "usingDefaultFilter": uses_default_filter,
        }));
    if !is_empty {
        return check;
    }
    check.with_remediation(if uses_default_filter {
        "An active Okta org publishes sign-in events constantly, so an empty week usually means the org URL points at a sandbox or an unused org. Check the Okta organization URL."
    } else {
        "The connection's Event filter matched nothing in seven days. Check the expression against the event types in Okta's System Log, or clear it to use the default event families."
    })
}
