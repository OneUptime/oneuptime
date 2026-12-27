//! Microsoft Entra ID (`MicrosoftEntraIdConnector.ts`): the tenant's sign-ins, directory changes
//! and Identity Protection's risk detections from Microsoft Graph; with Background and app
//! sign-ins on, those apps made for people and their own that failed; and with the Microsoft 365
//! audit log on, the Exchange, SharePoint, OneDrive and Teams records a security team acts on.

mod client;
mod passes;
mod remedies;

use crate::catalog::Provider;
use crate::microsoft::{is_guid, is_tenant};
use crate::redaction::redact_text;
use crate::transport::ConnectorTransport;
use crate::{
    iso, setting_switch, setting_text, CheckStatus, ConnectorCheck, ConnectorError,
    ConnectorSample, ConnectorSettings, FetchBudget, FetchOptions, FetchResult, FetchWindow,
    SecurityEventConnector, TestOptions, TestResult,
};
use async_trait::async_trait;
use chrono::{Duration, Utc};
use client::{Cloud, EntraClient, GraphLog, CLOUDS, CONTENT_TYPES, PAGE_SIZE};
use ou_security::connector_normalizers::microsoft_entra_id as entra;
use ou_security::log_parsers::js::js_prefix;
use ou_security::log_parsers::json::JsObject;
use passes::{names_of, needs_premium, reading_of, Reads, AUDIT_CHECK, MAX_DURATION};
use remedies::{graph_remediation, microsoft_365_remediation};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Instant;

const AUDIT_KEY: &str = "includeMicrosoft365Audit";
const BACKGROUND_KEY: &str = "includeBackgroundSignIns";

const AUTHENTICATION: (&str, &str) = ("authentication", "Authenticate with Microsoft Entra");
/// A test reads both kinds under one check.
const BACKGROUND: (&str, &str) = (
    "read-background-and-app-sign-ins",
    "Read background and app sign-ins",
);
const AVAILABLE: (&str, &str) = ("detections-available", "Records available to import");

/// The connector.
#[derive(Debug)]
pub struct MicrosoftEntraIdConnector {
    transport: Arc<dyn ConnectorTransport>,
}

struct Settings {
    tenant_id: String,
    client_id: String,
    client_secret: String,
    cloud: Cloud,
    reads: Reads,
}

fn reads_of(settings: &ConnectorSettings) -> Reads {
    Reads {
        background: setting_switch(&settings.config, BACKGROUND_KEY, false),
        microsoft_365: setting_switch(&settings.config, AUDIT_KEY, false),
    }
}

impl Settings {
    fn read(settings: &ConnectorSettings) -> Result<Self, ConnectorError> {
        let definition = Provider::MicrosoftEntraId.definition();
        let refuse = |key: &str, why: &str| {
            Err(ConnectorError::new(format!(
                "{} {why}",
                definition.field_title(key)
            )))
        };
        let tenant_id = setting_text(&settings.config, "tenantId");
        let client_id = setting_text(&settings.config, "clientId");
        let named = setting_text(&settings.config, "cloud");
        let client_secret = setting_text(&settings.secrets, "clientSecret");
        let reads = reads_of(settings);
        if !is_tenant(&tenant_id) {
            return refuse("tenantId", "must be the tenant GUID or its verified domain name (for example contoso.onmicrosoft.com).");
        }
        if reads.microsoft_365 && !is_guid(&tenant_id) {
            return refuse("tenantId", &format!("must be the tenant GUID to read the {}: the Office 365 Management API names a tenant only by its GUID.", definition.field_title(AUDIT_KEY)));
        }
        if !is_guid(&client_id) {
            return refuse("clientId", "must be the app registration's GUID.");
        }
        let named = if named.is_empty() { "public" } else { &named };
        let Some(cloud) = CLOUDS.into_iter().find(|cloud| cloud.name == named) else {
            let clouds = CLOUDS.map(|cloud| cloud.name).join(", ");
            return refuse("cloud", &format!("must be one of: {clouds}."));
        };
        if client_secret.is_empty() {
            return refuse("clientSecret", "is required.");
        }
        Ok(Self {
            tenant_id,
            client_id,
            client_secret,
            cloud,
            reads,
        })
    }
}

#[async_trait]
impl SecurityEventConnector for MicrosoftEntraIdConnector {
    /// Every pass's own bound, with room for the two tokens and one of each asked for again: the
    /// poller's, for one list, would leave each a page.
    fn fetch_budget(&self) -> FetchBudget {
        let everything = Reads {
            background: true,
            microsoft_365: true,
        };
        let (requests, records) = everything.bounds();
        FetchBudget {
            max_requests: Some(requests + 4),
            max_events: Some(records),
            max_duration: Some(MAX_DURATION),
        }
    }

    fn validate_settings(&self, settings: &ConnectorSettings) -> Result<(), ConnectorError> {
        Settings::read(settings).map(|_| ())
    }

    async fn test_connection(
        &self,
        settings: &ConnectorSettings,
        options: &TestOptions,
    ) -> TestResult {
        let started = Instant::now();
        let not_signed_in = |error: &ConnectorError, remediation: &str, why: &str| {
            let failed = check(AUTHENTICATION, CheckStatus::Fail, started, error.message())
                .with_remediation(remediation);
            std::iter::once(failed)
                .chain(later_checks(reads_of(settings), why))
                .collect::<Vec<_>>()
        };
        let parsed = match Settings::read(settings) {
            Ok(parsed) => parsed,
            Err(error) => {
                return not_signed_in(
                    &error,
                    "Correct the highlighted setting and test again. Nothing was contacted.",
                    "Skipped because the configuration is not usable.",
                )
                .into()
            }
        };
        let client = self.client(&parsed, options.request_timeout);
        if let Err(error) = client.sign_in().await {
            return not_signed_in(
                &error,
                "Check the Directory (tenant) ID, Application (client) ID and Cloud against the app registration's Overview page, and that the Client secret has not expired (Certificates & secrets). Rotate the secret with Update credentials if needed.",
                "Skipped because authentication failed.",
            )
            .into();
        }
        let signed_in = check(
            AUTHENTICATION,
            CheckStatus::Pass,
            started,
            &format!(
                "Microsoft Entra issued an access token for Microsoft Graph in the {} cloud.",
                parsed.cloud.label
            ),
        );
        let test = Test {
            client: &client,
            skip_availability: options.skip_availability,
            checks: vec![signed_in],
            samples: Vec::new(),
            counts: Map::new(),
            needs_premium: false,
            is_readable: true,
        };
        test.run(parsed.reads).await
    }

    async fn fetch_events(
        &self,
        settings: &ConnectorSettings,
        window: FetchWindow,
        options: &FetchOptions,
    ) -> Result<FetchResult, ConnectorError> {
        let parsed = Settings::read(settings)?;
        let client = self.client(&parsed, options.request_timeout);
        passes::read(&client, parsed.reads, window, options).await
    }
}

impl MicrosoftEntraIdConnector {
    /// The connector, asking Microsoft through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }

    fn client(&self, parsed: &Settings, timeout: std::time::Duration) -> EntraClient {
        EntraClient::new(
            parsed.cloud,
            parsed.tenant_id.clone(),
            parsed.client_id.clone(),
            parsed.client_secret.clone(),
            Arc::clone(&self.transport),
            timeout,
        )
    }
}

fn check(step: (&str, &str), status: CheckStatus, started: Instant, said: &str) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, status, started, said)
}

/// The checks after signing in, none of them made.
fn later_checks(reads: Reads, why: &str) -> Vec<ConnectorCheck> {
    let logs = [
        GraphLog::SignIns,
        GraphLog::DirectoryAudits,
        GraphLog::RiskDetections,
    ];
    logs.into_iter()
        .map(|log| {
            let (key, name, _) = names_of(log);
            (key, name)
        })
        .chain(reads.background.then_some(BACKGROUND))
        .chain(reads.microsoft_365.then_some(AUDIT_CHECK))
        .chain([AVAILABLE])
        .map(|(key, name)| ConnectorCheck::skipped(key, name, why))
        .collect()
}

/// A record as a check quotes it. One that cannot be read is no reason for a read that worked to
/// fail.
fn described(log: GraphLog, record: &JsObject) -> String {
    reading_of(log, record).map_or_else(
        || "a record the connection reads but does not import".to_owned(),
        |reading| js_prefix(&redact_text(&reading.message), 300).to_owned(),
    )
}

/// A connection's test, once it has signed in: a read of each log over the last day.
struct Test<'a> {
    client: &'a EntraClient,
    skip_availability: bool,
    checks: Vec<ConnectorCheck>,
    samples: Vec<ConnectorSample>,
    /// How many records of each log there are, by the name the details have them under.
    counts: Map<String, Value>,
    needs_premium: bool,
    is_readable: bool,
}

impl Test<'_> {
    async fn run(mut self, reads: Reads) -> TestResult {
        let now = Utc::now();
        let day = FetchWindow {
            start: now - Duration::days(1),
            end: now,
        };
        self.own_log(GraphLog::SignIns, "signInsLast24h", day).await;
        self.own_log(GraphLog::DirectoryAudits, "directoryChangesLast24h", day)
            .await;
        self.risk_detections(day).await;
        if reads.background {
            self.background_sign_ins(day).await;
        }
        if reads.microsoft_365 {
            self.audit_log().await;
        }
        let skipped = |why: &str| ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why);
        let available = if !self.is_readable {
            skipped("Skipped because a read check failed; fix that first and test again.")
        } else if self.skip_availability {
            skipped("Skipped in a queued test run: availability is only counted by the synchronous Test connection.")
        } else {
            self.available()
        };
        self.checks.push(available);
        TestResult {
            checks: self.checks,
            counts: None,
            samples: Some(self.samples).filter(|samples| !samples.is_empty()),
        }
    }

    /// A queued test only needs to know whether access works.
    fn probe_size(&self) -> usize {
        if self.skip_availability {
            1
        } else {
            PAGE_SIZE
        }
    }

    /// Reads a log the connection is for: one that cannot be read fails the test.
    async fn own_log(&mut self, log: GraphLog, count_key: &str, day: FetchWindow) {
        let (key, name, noun) = names_of(log);
        let step = (key, name);
        let started = Instant::now();
        match self.client.first_page(log, day, self.probe_size()).await {
            Ok(page) => {
                self.counts
                    .insert(count_key.to_owned(), page.count().into());
                let said = match page.records.first() {
                    Some(first) => {
                        self.samples.extend(sample_of(log, first));
                        format!("Microsoft Graph returned the tenant's {noun}; the latest in the last 24 hours: {}.", described(log, first))
                    }
                    None => format!("Microsoft Graph accepted a read of the tenant's {noun}. There were none in the last 24 hours."),
                };
                self.checks
                    .push(check(step, CheckStatus::Pass, started, &said));
            }
            Err(error) if log == GraphLog::SignIns && needs_premium(&error) => {
                self.needs_premium = true;
                self.checks.push(
                    check(step, CheckStatus::Warn, started, "This tenant has no Microsoft Entra ID P1 or P2 license, and Microsoft Graph gives out sign-ins only to tenants that do. Directory changes are still imported.")
                        .with_remediation("Sign-ins need Microsoft Entra ID P1 or P2 (included in Microsoft 365 E3 and E5, and Business Premium). Once the tenant has it, sign-ins are imported from the next poll."),
                );
            }
            Err(error) => {
                self.is_readable = false;
                self.checks.push(
                    check(step, CheckStatus::Fail, started, error.message())
                        .with_remediation(graph_remediation(&error, log, self.client.cloud)),
                );
            }
        }
    }

    /// What Identity Protection found: a warning when it cannot be read, as the rest still is.
    async fn risk_detections(&mut self, day: FetchWindow) {
        let log = GraphLog::RiskDetections;
        let (key, name, _) = names_of(log);
        let started = Instant::now();
        let made = match self.client.first_page(log, day, self.probe_size()).await {
            Ok(page) => {
                let count = page.count();
                let said = if page.records.is_empty() {
                    "Microsoft Graph accepted a read of Identity Protection's risk detections. There were none in the last 24 hours.".to_owned()
                } else {
                    format!("Microsoft Graph returned Identity Protection's risk detections: {count} in the last 24 hours.")
                };
                self.counts
                    .insert("riskDetectionsLast24h".to_owned(), count.into());
                check((key, name), CheckStatus::Pass, started, &said)
            }
            Err(error) => {
                let said = format!("{error} Sign-ins and directory changes are still imported.");
                check((key, name), CheckStatus::Warn, started, &said)
                    .with_remediation(graph_remediation(&error, log, self.client.cloud))
            }
        };
        self.checks.push(made);
    }

    async fn background_sign_ins(&mut self, day: FetchWindow) {
        let started = Instant::now();
        let mut unread: Vec<String> = Vec::new();
        let mut remediation = None;
        for log in [GraphLog::BackgroundSignIns, GraphLog::AppSignIns] {
            if let Err(error) = self.client.first_page(log, day, 1).await {
                unread.push(format!("{}: {error}", names_of(log).2));
                remediation
                    .get_or_insert_with(|| graph_remediation(&error, log, self.client.cloud));
            }
        }
        self.checks.push(match remediation {
            None => check(BACKGROUND, CheckStatus::Pass, started, "Microsoft Graph accepted a read of the sign-ins apps make for people in the background and of apps' own. The ones that fail are imported."),
            Some(remediation) => check(BACKGROUND, CheckStatus::Warn, started, &format!("Not read: {}", unread.join("; ")))
                .with_remediation(remediation),
        });
    }

    async fn audit_log(&mut self) {
        let started = Instant::now();
        let made = match self.client.subscribed().await {
            Ok(subscribed) => {
                let not_yet: Vec<&str> = CONTENT_TYPES
                    .into_iter()
                    .filter(|kind| !subscribed.contains(kind))
                    .collect();
                let reads = subscribed.join(", ");
                let said = if not_yet.is_empty() {
                    format!("The Office 365 Management API answered, and this app reads {reads}.")
                } else {
                    format!("The Office 365 Management API answered. The first poll subscribes this app to {}; Microsoft makes the first records of a new subscription available within 12 hours.", not_yet.join(", "))
                };
                check(AUDIT_CHECK, CheckStatus::Pass, started, &said)
                    .with_details(json!({ "subscribed": reads }))
            }
            Err(error) => check(AUDIT_CHECK, CheckStatus::Fail, started, error.message())
                .with_remediation(microsoft_365_remediation(Some(&error), self.client.cloud)),
        };
        self.checks.push(made);
    }

    /// What there is to import of the last day. One page is read of each, so a busy tenant has
    /// "500+".
    fn available(&mut self) -> ConnectorCheck {
        let count = |key: &str| {
            self.counts
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("0")
                .to_owned()
        };
        let (sign_ins, audits) = (count("signInsLast24h"), count("directoryChangesLast24h"));
        let risks = count("riskDetectionsLast24h");
        let counted = |count: &str, noun: &str| {
            format!("{count} {noun}{}", if count == "1" { "" } else { "s" })
        };
        let started = Instant::now();
        let made = if sign_ins == "0" && audits == "0" {
            check(AVAILABLE, CheckStatus::Warn, started, "No sign-ins or directory changes in the last 24 hours. Polling imports new ones as Microsoft Entra ID records them.")
                .with_remediation("A tenant people sign in to every day has sign-ins every day, so an empty day usually means the Directory (tenant) ID names a test tenant. Check it against the tenant's Overview page in the Microsoft Entra admin center.")
        } else {
            let mut parts = Vec::new();
            if !self.needs_premium {
                parts.push(counted(&sign_ins, "sign-in"));
            }
            parts.push(counted(&audits, "directory change"));
            if risks != "0" {
                parts.push(counted(&risks, "risk detection"));
            }
            let last = parts.pop().unwrap_or_default();
            let said = if parts.is_empty() {
                last
            } else {
                format!("{} and {last}", parts.join(", "))
            };
            check(
                AVAILABLE,
                CheckStatus::Pass,
                started,
                &format!("{said} in the last 24 hours."),
            )
        };
        let mut details = std::mem::take(&mut self.counts);
        details.insert("signInsLast24h".to_owned(), sign_ins.into());
        made.with_details(Value::Object(details))
    }
}

fn sample_of(log: GraphLog, record: &JsObject) -> Option<ConnectorSample> {
    let event =
        reading_of(log, record)?.into_event(entra::VENDOR_NAME, entra::PRODUCT_NAME, record);
    Some(ConnectorSample {
        id: event.event_uid,
        title: event.message,
        severity: event.severity_name,
        event_time: Some(iso(event.time)),
        ..ConnectorSample::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{answer, FakeApi};
    use crate::FetchPurpose;
    use serde_json::{json, Map};

    fn settings(config: serde_json::Value, secrets: serde_json::Value) -> ConnectorSettings {
        ConnectorSettings {
            provider: Provider::MicrosoftEntraId,
            config: config.as_object().cloned().unwrap_or_else(Map::new),
            secrets: secrets.as_object().cloned().unwrap_or_else(Map::new),
            alerting_only: false,
            blocking: None,
        }
    }

    #[tokio::test]
    async fn entra_validate_budget_and_test_connection_cover_edge_branches() {
        let api = FakeApi::new(|req, _| {
            if req.url.contains("/oauth2/v2.0/token") {
                return Ok(answer(
                    200,
                    &json!({ "access_token": "tok", "expires_in": 3600 }),
                ));
            }
            if req.url.contains("/riskDetections") {
                return Ok(answer(200, &json!({ "value": [] })));
            }
            if req.url.contains("/beta/auditLogs/signIns") {
                return Ok(answer(
                    400,
                    &json!({ "error": { "message": "beta refused" } }),
                ));
            }
            if req.url.contains("/subscriptions/list") {
                return Ok(answer(
                    403,
                    &json!({ "error": { "code": "AF10001", "message": "denied" } }),
                ));
            }
            Ok(answer(200, &json!({ "value": [] })))
        });
        let connector = MicrosoftEntraIdConnector::new(api);
        let budget = connector.fetch_budget();
        assert!(budget.max_requests.is_some() && budget.max_events.is_some());

        let guid = "11111111-2222-3333-4444-555555555555";
        assert!(connector
            .validate_settings(&settings(
                json!({ "tenantId": "bad tenant!", "clientId": guid }),
                json!({ "clientSecret": "s" })
            ))
            .is_err());
        assert!(connector
            .validate_settings(&settings(
                json!({ "tenantId": "contoso.onmicrosoft.com", "clientId": guid, "includeMicrosoft365Audit": true }),
                json!({ "clientSecret": "s" })
            ))
            .is_err());
        assert!(connector
            .validate_settings(&settings(
                json!({ "tenantId": guid, "clientId": "not-guid" }),
                json!({ "clientSecret": "s" })
            ))
            .is_err());
        assert!(connector
            .validate_settings(&settings(
                json!({ "tenantId": guid, "clientId": guid, "cloud": "mars" }),
                json!({ "clientSecret": "s" })
            ))
            .is_err());
        assert!(connector
            .validate_settings(&settings(
                json!({ "tenantId": guid, "clientId": guid }),
                json!({})
            ))
            .is_err());

        let valid = settings(
            json!({
                "tenantId": guid,
                "clientId": guid,
                "includeBackgroundSignIns": true,
                "includeMicrosoft365Audit": true
            }),
            json!({ "clientSecret": "secret" }),
        );
        let res = connector
            .test_connection(
                &valid,
                &TestOptions {
                    request_timeout: std::time::Duration::from_secs(5),
                    skip_availability: false,
                },
            )
            .await;
        assert!(res
            .checks
            .iter()
            .any(|c| c.key == BACKGROUND.0 && c.status == CheckStatus::Warn));
        assert!(res
            .checks
            .iter()
            .any(|c| c.key == AUDIT_CHECK.0 && c.status == CheckStatus::Fail));
        assert!(res
            .checks
            .iter()
            .any(|c| c.key == AVAILABLE.0 && c.status == CheckStatus::Warn));
    }

    #[tokio::test]
    async fn entra_sign_in_hints_and_m365_audit_log_error_and_subscription_branches() {
        let guid = "11111111-2222-3333-4444-555555555555";
        let base_settings = settings(
            json!({ "tenantId": guid, "clientId": guid }),
            json!({ "clientSecret": "secret" }),
        );
        // Exercise sign_in_hint across secret/app/tenant/scope/429/500 token refusals.
        for (status, body, expected_hint) in [
            (
                401,
                json!({ "error": "invalid_client", "error_codes": [7000215], "error_description": "bad secret" }),
                "client secret",
            ),
            (
                400,
                json!({ "error": "unauthorized_client", "error_codes": [700016], "error_description": "app missing" }),
                "Application (client) ID",
            ),
            (
                400,
                json!({ "error": "invalid_request", "error_codes": [90002], "error_description": "tenant missing" }),
                "did not find the tenant",
            ),
            (
                400,
                json!({ "error": "invalid_scope", "error_description": "bad scope" }),
                "token scope",
            ),
            (
                429,
                json!({ "error": "temporarily_unavailable", "error_description": "slow down" }),
                "throttled",
            ),
            (
                503,
                json!({ "error": "server_error", "error_description": "outage" }),
                "server-side error",
            ),
        ] {
            let api = FakeApi::new(move |_, _| Ok(answer(status, &body)));
            let connector = MicrosoftEntraIdConnector::new(api);
            let tested = connector
                .test_connection(
                    &base_settings,
                    &TestOptions {
                        request_timeout: std::time::Duration::from_secs(5),
                        skip_availability: true,
                    },
                )
                .await;
            assert!(tested.checks.iter().any(|c| c.status == CheckStatus::Fail));
            assert!(
                tested
                    .checks
                    .iter()
                    .any(|c| c.message.contains(expected_hint)),
                "status {status} missing hint {expected_hint:?} in {:?}",
                tested.checks
            );
        }

        // Exercise audit_log pass error path (transient 503 marks incomplete + retry warning)
        // and non-transient 403 path (stays complete, warns with remediation).
        let now = chrono::Utc::now();
        let window = FetchWindow {
            start: now - chrono::Duration::minutes(10),
            end: now,
        };
        let m365_settings = settings(
            json!({
                "tenantId": guid,
                "clientId": guid,
                "includeMicrosoft365Audit": true
            }),
            json!({ "clientSecret": "secret" }),
        );
        for (sub_status, expect_complete, expect_retry_word) in
            [(503u16, false, true), (403u16, true, false)]
        {
            let api = FakeApi::new(move |req, _| {
                if req.url.contains("/oauth2/v2.0/token") {
                    return Ok(answer(
                        200,
                        &json!({ "access_token": "tok", "expires_in": 3600 }),
                    ));
                }
                if req.url.contains("/subscriptions/list") {
                    return Ok(answer(
                        sub_status,
                        &json!({ "error": { "code": "AF10001", "message": "audit refused" } }),
                    ));
                }
                Ok(answer(200, &json!({ "value": [] })))
            });
            let connector = MicrosoftEntraIdConnector::new(api);
            let fetched = connector
                .fetch_events(
                    &m365_settings,
                    window,
                    &FetchOptions {
                        max_requests: 20,
                        max_events: 100,
                        request_timeout: std::time::Duration::from_secs(5),
                        sample_limit: 5,
                        purpose: FetchPurpose::Poll,
                        max_duration: None,
                        poll_interval_in_minutes: 5,
                    },
                )
                .await;
            assert!(fetched.is_ok(), "sub_status {sub_status}: {fetched:?}");
            if let Ok(result) = fetched {
                assert_eq!(result.complete, expect_complete, "sub_status {sub_status}");
                assert_eq!(
                    result.warnings.iter().any(|w| w.contains("next poll")),
                    expect_retry_word,
                    "sub_status {sub_status}: {:?}",
                    result.warnings
                );
                assert!(result
                    .checks
                    .iter()
                    .any(|c| c.key == AUDIT_CHECK.0 && c.status == CheckStatus::Warn));
            }
        }
    }
}
