//! Google SecOps (`GoogleSecOpsConnector.ts`): the detections of an instance's rules and of
//! Google's own, and its alerts, as OCSF Detection Findings.
//!
//! A poll goes by when Google created a detection: a rule that runs hourly makes them after the
//! time of what they found, behind a cursor that only moves forward. How one window is read, in
//! passes, is [`passes`]; how Google is asked, [`client`].
//!
//! Its settings are the catalog's: `config.region`, `config.instanceResourceName` and
//! `secrets.serviceAccountJson`, the pasted key as text. The hosts are Google's own, behind the
//! region allowlist and the rule that a key's `token_uri` is on a Google host.

mod client;
pub mod closer;
mod passes;

pub use client::{
    chronicle_api_base_url, extract_error_reason, GoogleSecOpsIocMatches, SCOPE as CHRONICLE_SCOPE,
};

use crate::catalog::{Provider, GOOGLE_SECOPS_REGIONS};
use crate::google::ServiceAccount;
use crate::redaction::redact_text;
use crate::transport::ConnectorTransport;
use crate::{
    iso, setting_text, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSample,
    ConnectorSettings, FetchBudget, FetchOptions, FetchResult, FetchWindow, SecurityEventConnector,
    TestOptions, TestResult,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use client::{Basis, CuratedRule, SearchPage, SecOpsClient, PAGE_SIZE};
use ou_security::connector_normalizers::google_secops as normalizer;
use ou_security::log_parsers::helpers::parse_event_time;
use ou_security::log_parsers::js::{is_js_whitespace, js_number_to_string};
use ou_security::log_parsers::json::{JsObject, JsValue};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};

const AUTHENTICATION: (&str, &str) = ("authentication", "Authenticate with Google");
const RULES: (&str, &str) = ("rule-detections-read", "Read rule detections");
const CURATED: (&str, &str) = ("curated-detections-read", "Read curated rule detections");
const ALERTS: (&str, &str) = ("alerts-view-read", "Read the alerts view");
const AVAILABLE: (&str, &str) = ("detections-available", "Detections available to import");

/// Curated (Google-authored) rule detections are optional: a tenant without that entitlement
/// answers 403, and some 400 or 404, on their route.
const CURATED_REMEDIATION: &str = "Curated (Google-authored) rule detections need that entitlement on the tenant. Nothing to fix unless you expect curated detections to be imported.";
const CONFIGURATION_REMEDIATION: &str =
    "Correct the highlighted setting and test again. Nothing was contacted.";
const READ_REMEDIATION: &str = "Grant roles/chronicle.viewer on the instance to the service account (it includes chronicle.legacies.legacySearchDetections, legacySearchCuratedDetections and chronicle.curatedRuleSetCategories.countAllCuratedRuleSetDetections), and confirm the instance resource name and region.";
/// Names the form as it is: a Data to import group where Alerts is fixed and a Detections box
/// widens what is imported.
const SCOPE_MISMATCH_REMEDIATION: &str = "Your rules create detections but alerting is not enabled on them. Edit the connection and select Detections under Data to import, or enable alerting on the rules in Google SecOps.";

/// The connector.
#[derive(Debug)]
pub struct GoogleSecOpsConnector {
    transport: Arc<dyn ConnectorTransport>,
}

struct Settings {
    region: String,
    instance: String,
    key: String,
}

/// The location of an instance's name, when it is one:
/// `projects/{project}/locations/{location}/instances/{instance}`, no part of which may turn the
/// address it goes into on to something else: `#` cuts the path, `?` adds to the query, `%` hides
/// a separator (`INSTANCE_REGEX`).
fn location_of(instance: &str) -> Option<&str> {
    let is_part = |part: &str| {
        !part.is_empty() && !part.contains(|c: char| is_js_whitespace(c) || "#?&%".contains(c))
    };
    match instance.split('/').collect::<Vec<_>>().as_slice() {
        ["projects", project, "locations", location, "instances", id]
            if is_part(project) && is_part(location) && is_part(id) =>
        {
            Some(*location)
        }
        _ => None,
    }
}

impl Settings {
    /// Every rule of Node's client, without the network (`resolveSettings`): the region one of
    /// Chronicle's, the instance's name in shape and in that region (`eu` and `europe` are one),
    /// and a key Google can be signed in with.
    fn read(settings: &ConnectorSettings) -> Result<Self, ConnectorError> {
        let definition = Provider::GoogleSecOps.definition();
        let refuse = |why: &str| Err(ConnectorError::new(why));
        let required = |key: &str| {
            Err(ConnectorError::new(format!(
                "{} is required.",
                definition.field_title(key)
            )))
        };
        // The key is stored as text: anything else there is no value a person typed.
        let key = match settings.secrets.get("serviceAccountJson") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(key)) => key.trim().to_owned(),
            Some(_) => return refuse("Service account JSON must be the key file's JSON text."),
        };
        let region = setting_text(&settings.config, "region");
        let instance = setting_text(&settings.config, "instanceResourceName");
        if region.is_empty() {
            return required("region");
        }
        if !GOOGLE_SECOPS_REGIONS.contains(&region.as_str()) {
            return refuse("Region must be a Google SecOps regional prefix like 'us' or 'europe'.");
        }
        if instance.is_empty() {
            return required("instanceResourceName");
        }
        let Some(location) = location_of(&instance) else {
            return refuse("Instance resource name must look like projects/{project}/locations/{location}/instances/{instance}.");
        };
        // Google writes its European multi-region either way.
        let is_europe = |name: &str| matches!(name, "eu" | "europe");
        if location != region && !(is_europe(location) && is_europe(&region)) {
            return refuse(
                "Region must match the locations segment of the instance resource name.",
            );
        }
        if key.is_empty() {
            return required("serviceAccountJson");
        }
        ServiceAccount::read(&key)?;
        Ok(Self {
            region,
            instance,
            key,
        })
    }

    fn client(
        &self,
        transport: &Arc<dyn ConnectorTransport>,
        timeout: StdDuration,
    ) -> Result<SecOpsClient, ConnectorError> {
        Ok(SecOpsClient::new(
            &self.region,
            &self.instance,
            ServiceAccount::read(&self.key)?,
            Arc::clone(transport),
            timeout,
        ))
    }
}

/// Searches enterprise-wide IOC matches in Google SecOps for `window`
/// (`GoogleSecOpsClient.searchEnterpriseIocMatches`).
///
/// # Errors
///
/// When the settings are invalid, Google refuses the request, or the request fails.
pub async fn search_enterprise_ioc_matches(
    settings: &ConnectorSettings,
    window: FetchWindow,
    max_matches: usize,
    transport: &Arc<dyn ConnectorTransport>,
) -> Result<GoogleSecOpsIocMatches, ConnectorError> {
    let client = Settings::read(settings)?.client(transport, StdDuration::from_secs(60))?;
    client
        .search_enterprise_ioc_matches(window, max_matches)
        .await
}

/// Whether settings name a Google SecOps instance Google can be asked with, without the network:
/// every rule of Node's `GoogleSecOpsClient` - the region one of Chronicle's, the instance's name
/// in shape and in that region, and a service account's key Google can be signed in with. A
/// destination that sends to Google SecOps is held to them too (`GoogleSecOpsSender.validateSettings`).
///
/// # Errors
///
/// The first rule broken, in Node's words.
pub fn validate_instance_settings(
    config: &serde_json::Map<String, Value>,
    secrets: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    Settings::read(&ConnectorSettings {
        provider: Provider::GoogleSecOps,
        config: config.clone(),
        secrets: secrets.clone(),
        alerting_only: true,
        blocking: None,
    })
    .map(|_| ())
    .map_err(|error| error.message().to_owned())
}

/// An answer of a tenant without curated rules: its other detections are still read
/// (`CURATED_OPTIONAL_STATUSES`).
fn is_optional(error: &ConnectorError) -> bool {
    matches!(error.status(), Some(400 | 403 | 404))
}

/// A count, written as JavaScript writes the number.
fn count_json(count: f64) -> Value {
    if count.fract() == 0.0 && count.abs() < 9_007_199_254_740_992.0 {
        // A whole number of at most 53 bits is exactly an i64.
        Value::from(count as i64)
    } else {
        json!(count)
    }
}

/// When Google created a record, and when what it found happened.
fn times_of(record: &JsObject) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
    let at = |camel, snake| parse_event_time(normalizer::either(record, camel, snake));
    (
        at("createdTime", "created_time"),
        at("detectionTime", "detection_time"),
    )
}

/// A run's sample of a record (`toSample`): the rule as its title, both of its times, and whether
/// Google marked it alerting.
fn sample_of(record: &JsObject, event: &NormalizedEvent) -> ConnectorSample {
    let (created, detected) = times_of(record);
    let title = if event.rule_name.is_empty() {
        &event.message
    } else {
        &event.rule_name
    };
    let is_alert = normalizer::detection_of(record).and_then(|rule| {
        ["alertState", "alert_state", "alerting"]
            .iter()
            .find_map(|key| {
                rule.get(key)
                    .filter(|value| !matches!(value, JsValue::Null))
            })
    });
    ConnectorSample {
        id: redact_text(&event.event_uid),
        title: redact_text(title),
        severity: event.severity_name.clone(),
        created_time: created.map(iso),
        event_time: detected.map(iso),
        is_alert: match is_alert {
            Some(JsValue::Bool(is_alert)) => Some(*is_alert),
            Some(JsValue::String(state)) => match state.as_str() {
                "ALERTING" => Some(true),
                "NOT_ALERTING" | "NON_ALERTING" => Some(false),
                _ => None,
            },
            _ => None,
        },
    }
}

/// A test's sample of a record a read check found (`toTestSample`): the finding's own words as
/// its title, and nothing of its alerting.
fn test_sample_of(record: &JsObject) -> Option<ConnectorSample> {
    if !normalizer::is_recognized(record) {
        return None;
    }
    let event = normalizer::normalize(record);
    let (created, detected) = times_of(record);
    Some(ConnectorSample {
        id: redact_text(&event.event_uid),
        title: redact_text(&event.message),
        severity: event.severity_name,
        created_time: created.map(iso),
        event_time: detected.map(iso),
        is_alert: None,
    })
}

#[async_trait]
impl SecurityEventConnector for GoogleSecOpsConnector {
    /// Every pass's own bound together: the poller's, for one list, would let one starve the
    /// others.
    fn fetch_budget(&self) -> FetchBudget {
        let (requests, records, duration) = passes::bounds();
        FetchBudget {
            max_requests: Some(requests),
            max_events: Some(records),
            max_duration: Some(duration),
        }
    }

    fn validate_settings(&self, settings: &ConnectorSettings) -> Result<(), ConnectorError> {
        Settings::read(settings).map(|_| ())
    }

    /// The checks of the three reads a poll makes, then what there is to import with the saved
    /// Data to import and with the other: "connected, and nothing comes" is most often rules that
    /// make detections none of which alert, with Alerts alone imported. Never fails: every
    /// failure is a check.
    async fn test_connection(
        &self,
        settings: &ConnectorSettings,
        options: &TestOptions,
    ) -> TestResult {
        let started = Instant::now();
        let skipped = |why: &str| ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why);
        let client = Settings::read(settings)
            .and_then(|parsed| parsed.client(&self.transport, options.request_timeout));
        let client = match client {
            Ok(client) => client,
            Err(error) => {
                return vec![
                    check(AUTHENTICATION, CheckStatus::Fail, started, error.message())
                        .with_remediation(CONFIGURATION_REMEDIATION),
                    skipped("Skipped because the configuration is not usable."),
                ]
                .into()
            }
        };
        if let Err(error) = client.token().await {
            return vec![
                check(AUTHENTICATION, CheckStatus::Fail, started, error.message())
                    .with_remediation("The token exchange happens at Google's OAuth endpoint before Chronicle is contacted. Re-download the service account key, confirm it belongs to the project the instance is bound to, and check this host's clock."),
                skipped("Skipped because authentication failed."),
            ]
            .into();
        }
        let mut checks = vec![check(
            AUTHENTICATION,
            CheckStatus::Pass,
            started,
            "Google accepted the service account credentials.",
        )];
        let alerting_only = settings.alerting_only;
        let now = Utc::now();
        let (rules, rule_record) = rules_check(&client, now, alerting_only).await;
        // A tenant without curated rules still has rule detections and alerts to count.
        let curated = curated_check(&client, now, alerting_only).await;
        let (alerts, alert_record) = alerts_check(&client, now, alerting_only).await;
        let is_read = [&rules, &alerts]
            .iter()
            .all(|check| check.status != CheckStatus::Fail);
        checks.extend([rules, curated, alerts]);
        let samples: Vec<ConnectorSample> = [rule_record, alert_record]
            .iter()
            .flatten()
            .filter_map(test_sample_of)
            .collect();
        let mut counts = None;
        checks.push(if !is_read {
            skipped("Skipped because a read check failed; fix that first and test again.")
        } else if options.skip_availability {
            // A queued test only needs to know whether access works: eight more probes at the
            // worker's deadline could outlive its job.
            skipped("Skipped in a queued test run: availability is only counted by the synchronous Test connection.")
        } else {
            let (available, counted) = available(&client, now, alerting_only).await;
            counts = counted;
            available
        });
        TestResult {
            checks,
            counts,
            samples: Some(samples).filter(|samples| !samples.is_empty()),
        }
    }

    async fn fetch_events(
        &self,
        settings: &ConnectorSettings,
        window: FetchWindow,
        options: &FetchOptions,
    ) -> Result<FetchResult, ConnectorError> {
        let client = Settings::read(settings)?.client(&self.transport, options.request_timeout)?;
        passes::read(&client, settings.alerting_only, window, options).await
    }
}

impl GoogleSecOpsConnector {
    /// The connector, asking Google through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }
}

fn check(step: (&str, &str), status: CheckStatus, started: Instant, said: &str) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, status, started, said)
}

fn days_before(now: DateTime<Utc>, days: i64) -> FetchWindow {
    FetchWindow {
        start: now - Duration::days(days),
        end: now,
    }
}

/// One record by created time over the last day: the right to search detections, without reading
/// them.
async fn rules_check(
    client: &SecOpsClient,
    now: DateTime<Utc>,
    alerting_only: bool,
) -> (ConnectorCheck, Option<JsObject>) {
    let started = Instant::now();
    let day = days_before(now, 1);
    match client
        .search(day, Basis::Created, alerting_only, 1, None, None)
        .await
    {
        Ok(page) => {
            let count = page.detections.len();
            let said = format!("Rule detections can be read by created time ({count} returned for a one-record probe over the last 24 hours).");
            let check = check(RULES, CheckStatus::Pass, started, &said)
                .with_details(json!({ "returned": count }));
            (check, page.detections.into_iter().next())
        }
        Err(error) => {
            let failed = check(RULES, CheckStatus::Fail, started, error.message())
                .with_remediation(READ_REMEDIATION);
            (failed, None)
        }
    }
}

/// Whether Google's own rules' detections can be read: which of them found anything this week,
/// and one record of the busiest's. The curated search has no wildcard, so a tenant whose curated
/// rules found nothing has nothing to probe: the count still says the read is allowed.
async fn curated_check(
    client: &SecOpsClient,
    now: DateTime<Utc>,
    alerting_only: bool,
) -> ConnectorCheck {
    let started = Instant::now();
    let week = days_before(now, 7);
    let probed = async {
        let rules = client.curated_counts(week).await?;
        let mut busiest: Option<&CuratedRule> = None;
        for rule in &rules {
            if busiest.is_none_or(|busiest| rule.count > busiest.count) {
                busiest = Some(rule);
            }
        }
        let Some(busiest) = busiest else {
            return Ok((0, None));
        };
        let page = client
            .search(
                week,
                Basis::Created,
                alerting_only,
                1,
                Some(busiest.id.as_str()),
                None,
            )
            .await?;
        let found = (busiest.id.clone(), page.detections.len());
        Ok::<_, ConnectorError>((rules.len(), Some(found)))
    };
    match probed.await {
        Ok((count, Some((rule, returned)))) => {
            let plural = if count == 1 { "rule" } else { "rules" };
            let said = format!("Curated rule detections can be read by created time: {count} curated {plural} produced detections in the last 7 days ({returned} returned for a one-record probe of {rule}).");
            check(CURATED, CheckStatus::Pass, started, &said).with_details(
                json!({ "curatedRulesWithDetections": count, "returned": returned }),
            )
        }
        Ok(_) => check(CURATED, CheckStatus::Pass, started, "Curated rule detection counts can be read. No curated rule produced detections in the last 7 days, so there are no curated detections to import yet.")
            .with_details(json!({ "curatedRulesWithDetections": 0, "returned": 0 })),
        Err(error) if is_optional(&error) => {
            let status = error.status().unwrap_or(0);
            let said = format!("Curated rule detections are not readable on this tenant (HTTP {status}). Polling continues with rule detections and the alerts view.");
            check(CURATED, CheckStatus::Warn, started, &said)
                .with_remediation(CURATED_REMEDIATION)
                .with_details(json!({ "httpStatus": status, "error": error.message() }))
        }
        Err(error) => check(CURATED, CheckStatus::Fail, started, error.message())
            .with_remediation(READ_REMEDIATION),
    }
}

/// One alert of the last day's alerts view: the right the third pass needs.
async fn alerts_check(
    client: &SecOpsClient,
    now: DateTime<Utc>,
    alerting_only: bool,
) -> (ConnectorCheck, Option<JsObject>) {
    let started = Instant::now();
    match client
        .alerts_view(days_before(now, 1), 1, !alerting_only)
        .await
    {
        Ok(view) => {
            let (status, said) = if view.is_complete {
                let said = format!(
                    "The alerts view can be read by detection time ({} matched in the last 24 hours).",
                    js_number_to_string(view.baseline)
                );
                (CheckStatus::Pass, said)
            } else {
                (CheckStatus::Warn, "The alerts view answered but the stream ended without confirming it was complete. Reads work; a complete read is not confirmed.".to_owned())
            };
            let check = check(ALERTS, status, started, &said).with_details(json!({
                "baselineAlertsCount": count_json(view.baseline),
                "complete": view.is_complete,
            }));
            (check, view.alerts.into_iter().next())
        }
        Err(error) => {
            let failed = check(ALERTS, CheckStatus::Fail, started, error.message())
                .with_remediation("Grant roles/chronicle.viewer on the instance to the service account (it includes chronicle.legacies.legacyFetchAlertsView), and confirm the instance resource name and region.");
            (failed, None)
        }
    }
}

/// What one choice of Data to import has to offer (`ScopeAvailability`): the alerts view counts
/// without giving the alerts, and of a search one page is read, so a busy tenant has "1000+".
struct Scope {
    alerting_only: bool,
    alerts: [f64; 2],
    rules: [String; 2],
    has_more: bool,
    total: f64,
}

impl Scope {
    async fn probe(
        client: &SecOpsClient,
        now: DateTime<Utc>,
        alerting_only: bool,
    ) -> Result<Self, ConnectorError> {
        let (day, week) = (days_before(now, 1), days_before(now, 7));
        let matched = |window| client.alerts_view(window, 1, !alerting_only);
        let alerts = [matched(day).await?.matched, matched(week).await?.matched];
        let created =
            |window| client.search(window, Basis::Created, alerting_only, PAGE_SIZE, None, None);
        let (in_a_day, in_a_week) = (created(day).await?, created(week).await?);
        let has_more = |page: &SearchPage| page.next.is_some() || page.is_cut;
        let count = |page: &SearchPage| {
            if has_more(page) || page.detections.len() >= PAGE_SIZE {
                format!("{PAGE_SIZE}+")
            } else {
                page.detections.len().to_string()
            }
        };
        Ok(Self {
            alerting_only,
            rules: [count(&in_a_day), count(&in_a_week)],
            has_more: has_more(&in_a_week),
            total: alerts[1] + in_a_week.detections.len() as f64,
            alerts,
        })
    }

    /// What the Data to import group has checked, read as "with <this>".
    fn words(&self) -> &'static str {
        if self.alerting_only {
            "Alerts only"
        } else {
            "Alerts and Detections selected"
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "scope": if self.alerting_only { "alerts-only" } else { "alerts-and-detections" },
            "alertsViewLast24h": count_json(self.alerts[0]),
            "alertsViewLast7d": count_json(self.alerts[1]),
            "ruleDetectionsCreatedLast24h": self.rules[0],
            "ruleDetectionsCreatedLast7d": self.rules[1],
            "hasMoreLast7d": self.has_more,
        })
    }
}

/// What there is to import with the connection's choice of data, and with the other, over a day
/// and a week (`availabilityCheck`): a tenant whose rules make detections that do not alert looks
/// connected and imports nothing.
async fn available(
    client: &SecOpsClient,
    now: DateTime<Utc>,
    alerting_only: bool,
) -> (ConnectorCheck, Option<Value>) {
    let started = Instant::now();
    let probed = async {
        let saved = Scope::probe(client, now, alerting_only).await?;
        let other = Scope::probe(client, now, !alerting_only).await?;
        Ok::<_, ConnectorError>((saved, other))
    };
    let (saved, other) = match probed.await {
        Ok(scopes) => scopes,
        Err(error) => {
            let said = format!("Could not count the detections available to import: {error}");
            let uncounted = check(AVAILABLE, CheckStatus::Warn, started, &said).with_remediation(
                "Reads work, so polling can proceed; re-run the test to retry the counts.",
            );
            return (uncounted, None);
        }
    };
    let mut counts = saved.to_json();
    counts["otherScope"] = other.to_json();
    let alerts = |count: f64| js_number_to_string(count);
    let made = if saved.total > 0.0 {
        check(AVAILABLE, CheckStatus::Pass, started, &format!("With the saved Data to import ({}): last 24 hours {} rule detections created and {} alerts in the alerts view; last 7 days {} and {}.", saved.words(), saved.rules[0], alerts(saved.alerts[0]), saved.rules[1], alerts(saved.alerts[1])))
    } else if other.total > 0.0 {
        check(AVAILABLE, CheckStatus::Warn, started, &format!("Nothing is available with the saved Data to import ({}) in the last 7 days, but {} rule detections and {} alerts-view records exist with {}.", saved.words(), other.rules[1], alerts(other.alerts[1]), other.words()))
            .with_remediation(if saved.alerting_only {
                SCOPE_MISMATCH_REMEDIATION
            } else {
                "Reading Alerts only returned records that reading Alerts and Detections did not; re-run the test, and if it persists inspect the tenant's alerting configuration."
            })
    } else {
        check(AVAILABLE, CheckStatus::Warn, started, "No detections were created in the last 7 days. Polling will import new detections as Google creates them.")
            .with_remediation("Check that your rules are enabled and run on a schedule in Google SecOps. A quiet tenant is not a connector fault.")
    };
    (made.with_details(counts.clone()), Some(counts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google::tests::test_service_account_key;
    use crate::testing::{answer, FakeApi};
    use ou_security::log_parsers::json;

    #[test]
    fn secops_helpers_validate_settings_format_counts_and_samples() {
        let mut config = serde_json::Map::new();
        let mut secrets = serde_json::Map::new();
        assert!(validate_instance_settings(&config, &secrets).is_err());

        config.insert("region".to_owned(), json!("us"));
        config.insert(
            "instanceResourceName".to_owned(),
            json!("projects/p1/locations/us/instances/11111111-2222-3333-4444-555555555555"),
        );
        secrets.insert(
            "serviceAccountJson".to_owned(),
            json!(test_service_account_key()),
        );
        assert!(validate_instance_settings(&config, &secrets).is_ok());

        assert_eq!(count_json(42.0), json!(42));
        assert_eq!(count_json(1.5), json!(1.5));

        let non_alert = json::parse(
            r#"{
                "id": "de_1",
                "type": "RULE_DETECTION",
                "createdTime": "2026-01-01T00:00:00Z",
                "detectionTime": "2026-01-01T00:00:00Z",
                "detection": [{ "ruleName": "My Rule", "alertState": "NOT_ALERTING" }]
            }"#,
        );
        if let Some(JsValue::Object(rec)) = non_alert {
            let ev = normalizer::normalize(&rec);
            let s = sample_of(&rec, &ev);
            assert_eq!(s.is_alert, Some(false));
            assert!(test_sample_of(&rec).is_some());
        }
        assert!(test_sample_of(&JsObject::new()).is_none());
    }

    #[tokio::test]
    async fn secops_alerts_and_availability_checks_cover_incomplete_empty_and_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let api = FakeApi::new(|req, _| {
            if req.url.contains("oauth2.googleapis.com/token") {
                return Ok(answer(
                    200,
                    &json!({ "access_token": "tok", "expires_in": 3600 }),
                ));
            }
            if req.url.contains("legacy:legacyFetchAlertsView") {
                return Ok(answer(
                    200,
                    &json!([{ "baselineAlertsCount": 0, "complete": false }]),
                ));
            }
            if req.url.contains("Detections") {
                return Ok(answer(
                    400,
                    &json!({ "error": { "message": "bad search" } }),
                ));
            }
            Ok(answer(200, &json!({})))
        });
        let mut config = serde_json::Map::new();
        config.insert("region".to_owned(), json!("us"));
        config.insert(
            "instanceResourceName".to_owned(),
            json!("projects/p1/locations/us/instances/11111111-2222-3333-4444-555555555555"),
        );
        let mut secrets = serde_json::Map::new();
        secrets.insert(
            "serviceAccountJson".to_owned(),
            json!(test_service_account_key()),
        );
        let settings = Settings::read(&ConnectorSettings {
            provider: Provider::GoogleSecOps,
            config,
            secrets,
            alerting_only: true,
            blocking: None,
        })?;
        let transport: Arc<dyn ConnectorTransport> = api;
        let client = settings.client(&transport, StdDuration::from_secs(5))?;
        let now = Utc::now();

        let (check_incomplete, _) = alerts_check(&client, now, true).await;
        assert_eq!(check_incomplete.status, CheckStatus::Warn);

        let (avail_err, counts_none) = available(&client, now, true).await;
        assert_eq!(avail_err.status, CheckStatus::Warn);
        assert!(counts_none.is_none());
        Ok(())
    }
}
