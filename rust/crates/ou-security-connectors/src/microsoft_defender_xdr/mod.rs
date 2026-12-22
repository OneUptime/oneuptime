//! Microsoft Defender XDR's alerts (`MicrosoftDefenderXdrConnector.ts`,
//! `MicrosoftDefenderXdrClient.ts`): `GET /v1.0/security/alerts_v2` of Microsoft Graph
//! (<https://learn.microsoft.com/graph/api/security-list-alerts_v2>), by when Defender created
//! them.
//!
//! Graph lists alerts newest first and documents no other order, so a read that stops early cannot
//! say where the next goes on from: the poller reads a shorter window from the same start.

mod blocking;

use crate::catalog::{Provider, BLOCK_INDICATORS_KEY};
use crate::microsoft::{
    is_guid, is_tenant, App, MicrosoftClient, RefusedSignIn, GOVERNMENT_LOGIN, PUBLIC_LOGIN,
};
use crate::transport::{ConnectorTransport, HttpResponse};
use crate::{
    iso, setting_text, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSample,
    ConnectorSettings, FetchOptions, FetchResult, FetchWindow, SecurityEventConnector, TestOptions,
    TestResult,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use http::Method;
use ou_http_kit::parse_retry_after;
use ou_security::connector_normalizers::microsoft_defender_xdr as normalizer;
use ou_security::log_parsers::helpers::read_string;
use ou_security::log_parsers::json::JsObject;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};

const PRODUCT: &str = "Microsoft Defender XDR";
const ALERTS: &str = "alerts request";
/// What Microsoft's own examples page by; a larger page is not documented.
const PAGE_SIZE: usize = 100;

const AUTHENTICATION: (&str, &str) = ("authentication", "Authenticate with Microsoft Entra");
const READ: (&str, &str) = ("read-permission", "Read alerts from Microsoft Graph");
const AVAILABLE: (&str, &str) = ("detections-available", "Alerts available to import");

const UNORDERED: &str = "Microsoft Graph lists alerts newest first and documents no way to sort them oldest first, so this run cannot name a point to resume from.";

/// The clouds a tenant can be in, and where each signs in and answers. A GCC tenant is in the
/// worldwide one, and one in GCC High in `usgov`.
const CLOUDS: [(&str, &str, &str); 2] = [
    ("public", PUBLIC_LOGIN, "https://graph.microsoft.com"),
    ("usgov", GOVERNMENT_LOGIN, "https://graph.microsoft.us"),
];

/// The connector.
#[derive(Debug)]
pub struct MicrosoftDefenderXdrConnector {
    transport: Arc<dyn ConnectorTransport>,
}

struct Settings {
    tenant_id: String,
    client_id: String,
    client_secret: String,
    cloud: &'static str,
    login_host: &'static str,
    graph_host: &'static str,
}

impl Settings {
    fn read(settings: &ConnectorSettings) -> Result<Self, ConnectorError> {
        let definition = Provider::MicrosoftDefenderXdr.definition();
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
        if !is_tenant(&tenant_id) {
            return refuse("tenantId", "must be the tenant GUID or its verified domain name (for example contoso.onmicrosoft.com).");
        }
        if !is_guid(&client_id) {
            return refuse("clientId", "must be the app registration's GUID.");
        }
        let named = if named.is_empty() { "public" } else { &named };
        let Some((cloud, login_host, graph_host)) =
            CLOUDS.into_iter().find(|(cloud, _, _)| *cloud == named)
        else {
            return refuse("cloud", "must be one of: public, usgov.");
        };
        if client_secret.is_empty() {
            return refuse("clientSecret", "is required.");
        }
        Ok(Self {
            tenant_id,
            client_id,
            client_secret,
            cloud,
            login_host,
            graph_host,
        })
    }

    fn client(
        &self,
        transport: &Arc<dyn ConnectorTransport>,
        timeout: StdDuration,
    ) -> MicrosoftClient {
        let app = App {
            login_host: self.login_host,
            tenant_id: self.tenant_id.clone(),
            client_id: self.client_id.clone(),
            client_secret: self.client_secret.clone(),
        };
        MicrosoftClient::new(PRODUCT, app, sign_in_hint, Arc::clone(transport), timeout)
    }
}

fn sign_in_hint(refused: &RefusedSignIn) -> &'static str {
    if refused.is_of_the_secret() {
        "Microsoft Entra rejected the client secret. It is wrong, expired, or belongs to a different app registration; create a new secret under Certificates & secrets and update the connection's credentials."
    } else if refused.is_of_the_app() {
        "Microsoft Entra did not find the Application (client) ID in this tenant. Check the Directory (tenant) ID and Application (client) ID, and that the Cloud matches where the tenant lives."
    } else if refused.is_of_the_tenant() {
        "Microsoft Entra did not find the tenant. Check the Directory (tenant) ID and the Cloud setting."
    } else if refused.error == "invalid_scope" {
        "Microsoft Entra rejected the token scope for Microsoft Graph in this cloud. Check the Cloud setting."
    } else {
        match refused.status {
            429 => "Microsoft Entra throttled the token request. The next poll retries automatically.",
            500.. => "Microsoft Entra reported a server-side error. The next poll retries the same window.",
            404 => "The token endpoint was not found. The Directory (tenant) ID is usually malformed.",
            _ => "",
        }
    }
}

/// What a refused read of alerts most likely means.
fn read_hint(response: &HttpResponse) -> String {
    match response.status {
        401 => "Microsoft Graph did not accept the access token. Check that the Cloud setting matches the tenant and that the app registration has not been disabled.".to_owned(),
        403 => "The app registration lacks the SecurityAlert.Read.All application permission for Microsoft Graph with admin consent, or the tenant has no Microsoft Defender XDR license.".to_owned(),
        404 => "Microsoft Graph did not find the security alerts endpoint. Check the Cloud setting.".to_owned(),
        429 => {
            let asked = response
                .header("retry-after")
                .and_then(|after| parse_retry_after(after, Utc::now(), StdDuration::MAX))
                .map(|after| format!("; it asked to retry after {} seconds", after.as_secs()))
                .unwrap_or_default();
            format!("Microsoft Graph throttled the request{asked}. The next poll retries the same window.")
        }
        500.. => "Microsoft Graph reported a server-side error. The next poll retries the same window.".to_owned(),
        400 => "Microsoft Graph rejected the query. Copy the message for support; the request is built by OneUptime, not from your settings.".to_owned(),
        _ => String::new(),
    }
}

/// A page of alerts, and the address of the next one.
struct Page {
    alerts: Vec<JsObject>,
    next: Option<String>,
}

/// The first page of the alerts created from `start` up to, but not at, `end`.
fn alerts_url(graph_host: &str, start: DateTime<Utc>, end: DateTime<Utc>, size: usize) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "$filter",
            &format!(
                "createdDateTime ge {} and createdDateTime lt {}",
                iso(start),
                iso(end)
            ),
        )
        .append_pair("$top", &size.to_string())
        .finish();
    format!("{graph_host}/v1.0/security/alerts_v2?{query}")
}

async fn page_at(
    client: &MicrosoftClient,
    graph_host: &str,
    url: String,
) -> Result<Page, ConnectorError> {
    let request = client.request(Method::GET, url);
    let response = client.ask(ALERTS, graph_host, request).await?;
    if !response.is_success() {
        return Err(client.refused(ALERTS, &response, &read_hint(&response)));
    }
    let body = client.object(ALERTS, &response)?;
    let next = body
        .get("@odata.nextLink")
        .and_then(|link| link.as_str())
        .filter(|link| !link.is_empty())
        .map(|link| client.followed(ALERTS, graph_host, link))
        .transpose()?;
    Ok(Page {
        alerts: client.values(ALERTS, body)?,
        next,
    })
}

/// What to do about a read that failed.
fn read_remediation(error: &ConnectorError) -> &'static str {
    match error.status() {
        Some(403) => "In the app registration, add the Microsoft Graph application permission SecurityAlert.Read.All and select Grant admin consent. The tenant also needs Microsoft Defender XDR licensing. Consent changes take a few minutes to apply.",
        Some(401) => "The token was minted but Microsoft Graph refused it. Check that the Cloud setting matches the tenant's cloud and that the app registration is enabled.",
        Some(429) => "Microsoft Graph is throttling this app. Wait a few minutes (at least the Retry-After period when the message names one) and test again; scheduled polls retry automatically.",
        None if error.message().contains("did not complete") => "Microsoft Graph did not answer in time. Check outbound connectivity from the OneUptime API and worker processes to graph.microsoft.com (or graph.microsoft.us).",
        _ => "Read the message prefix to see which step failed, then follow the troubleshooting section of the Microsoft Defender XDR integration docs.",
    }
}

#[async_trait]
impl SecurityEventConnector for MicrosoftDefenderXdrConnector {
    fn validate_settings(&self, settings: &ConnectorSettings) -> Result<(), ConnectorError> {
        Settings::read(settings).map(|_| ())
    }

    async fn test_connection(
        &self,
        settings: &ConnectorSettings,
        options: &TestOptions,
    ) -> TestResult {
        let blocks = settings.config.get(BLOCK_INDICATORS_KEY) == Some(&Value::Bool(true));
        let parsed = Settings::read(settings);
        let mut checks = match &parsed {
            Ok(parsed) => {
                let client = parsed.client(&self.transport, options.request_timeout);
                read_checks(&client, parsed).await
            }
            Err(error) => {
                let why = "Skipped because the configuration is not usable.";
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
            }
        };
        if blocks {
            let has_signed_in = checks
                .iter()
                .any(|check| check.key == AUTHENTICATION.0 && check.status == CheckStatus::Pass);
            checks.push(match parsed {
                Ok(parsed) if has_signed_in => blocking::check(&self.transport, &parsed).await,
                _ => blocking::skipped(),
            });
        }
        checks.into()
    }

    async fn fetch_events(
        &self,
        settings: &ConnectorSettings,
        window: FetchWindow,
        options: &FetchOptions,
    ) -> Result<FetchResult, ConnectorError> {
        let parsed = Settings::read(settings)?;
        let client = parsed.client(&self.transport, options.request_timeout);
        let mut alerts: Vec<JsObject> = Vec::new();
        // Pages are what the bound on requests is for: a token is a cost of its own, which would
        // take a page from a poll that has few.
        let mut pages = 0;
        let mut next = Some(alerts_url(
            parsed.graph_host,
            window.start,
            window.end,
            PAGE_SIZE,
        ));
        let mut stopped = None;
        while let Some(url) = next {
            if pages >= options.max_requests.max(1) {
                stopped = Some(format!(
                    "{pages} alerts requests (the per-run request limit)"
                ));
                break;
            }
            let page = page_at(&client, parsed.graph_host, url).await?;
            pages += 1;
            let room = options.max_events.max(1).saturating_sub(alerts.len());
            let is_cut = page.alerts.len() > room;
            alerts.extend(page.alerts.into_iter().take(room));
            next = page.next;
            if is_cut || (next.is_some() && alerts.len() >= options.max_events.max(1)) {
                stopped = Some(format!(
                    "{} alerts (the per-run record limit)",
                    alerts.len()
                ));
                break;
            }
        }

        let mut result = FetchResult {
            fetched_count: alerts.len() as u64,
            complete: stopped.is_none(),
            request_count: client.request_count(),
            ..FetchResult::default()
        };
        for alert in &alerts {
            if !normalizer::is_recognized(alert) {
                result.rejected_count += 1;
                continue;
            }
            let event = normalizer::normalize(alert);
            if result.samples.len() < options.sample_limit {
                result.samples.push(ConnectorSample {
                    id: event.event_uid.clone(),
                    title: event.message.clone(),
                    severity: event.severity_name.clone(),
                    created_time: Some(read_string(alert, "createdDateTime"))
                        .filter(|created| !created.is_empty()),
                    event_time: Some(iso(event.time)),
                    is_alert: None,
                });
            }
            result.events.push(event);
        }
        if let Some(at) = stopped {
            result.warnings.push(format!(
                "Stopped after {at} before reading the whole window. {UNORDERED}"
            ));
        }
        Ok(result)
    }
}

impl MicrosoftDefenderXdrConnector {
    /// The connector, asking Microsoft through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }
}

fn check(step: (&str, &str), status: CheckStatus, started: Instant, said: &str) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, status, started, said)
}

/// Signing in, one alert read, and how many there are, each asked once the one before passed: a
/// report names one cause, not each thing it stops.
async fn read_checks(client: &MicrosoftClient, parsed: &Settings) -> Vec<ConnectorCheck> {
    let started = Instant::now();
    if let Err(error) = client.token(parsed.graph_host).await {
        let why = "Skipped because authentication failed.";
        return vec![
            check(AUTHENTICATION, CheckStatus::Fail, started, error.message())
                .with_remediation("Check the Directory (tenant) ID, Application (client) ID and Cloud against the app registration's Overview page, and that the Client secret has not expired (Certificates & secrets). Rotate the secret with Update credentials if needed."),
            ConnectorCheck::skipped(READ.0, READ.1, why),
            ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why),
        ];
    }
    let cloud = if parsed.cloud == "usgov" {
        "Azure Government"
    } else {
        "Azure public"
    };
    let mut checks = vec![check(
        AUTHENTICATION,
        CheckStatus::Pass,
        started,
        &format!(
            "Microsoft Entra issued an access token for Microsoft Graph in the {cloud} cloud."
        ),
    )];

    let now = Utc::now();
    let first_page = |days: i64, size: usize| {
        let url = alerts_url(parsed.graph_host, now - Duration::days(days), now, size);
        page_at(client, parsed.graph_host, url)
    };
    let started = Instant::now();
    match first_page(1, 1).await {
        Ok(page) => {
            let (count, plural) = (
                page.alerts.len(),
                if page.alerts.len() == 1 { "" } else { "s" },
            );
            checks.push(check(READ, CheckStatus::Pass, started, &format!("Microsoft Graph accepted a read of security alerts ({count} record{plural} returned for a one-record probe over the last 24 hours).")));
        }
        Err(error) => {
            checks.push(
                check(READ, CheckStatus::Fail, started, error.message())
                    .with_remediation(read_remediation(&error)),
            );
            let why = "Skipped because the read check failed.";
            checks.push(ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why));
            return checks;
        }
    }

    let started = Instant::now();
    let counted = async {
        Ok::<_, ConnectorError>((
            first_page(1, PAGE_SIZE).await?,
            first_page(7, PAGE_SIZE).await?,
        ))
    };
    checks.push(match counted.await {
        Ok((day, week)) => available(&day, &week, started),
        Err(error) => check(AVAILABLE, CheckStatus::Fail, started, error.message())
            .with_remediation(read_remediation(&error)),
    });
    checks
}

/// What there is to import. One page is read of each, so a tenant with more has "100+".
fn available(day: &Page, week: &Page, started: Instant) -> ConnectorCheck {
    let label = |page: &Page| match page.next {
        Some(_) => format!("{PAGE_SIZE}+"),
        None => page.alerts.len().to_string(),
    };
    let (in_a_day, in_a_week) = (label(day), label(week));
    let made = if in_a_day == "0" && in_a_week == "0" {
        check(AVAILABLE, CheckStatus::Warn, started, "No alerts were created in the last 7 days. Polling will import new alerts as Microsoft Defender XDR creates them.")
            .with_remediation("Confirm that alerts exist for this tenant in the Microsoft Defender portal (Incidents & alerts). A tenant with no onboarded Defender workloads produces none.")
    } else {
        let plural = if in_a_day == "1" { "" } else { "s" };
        check(AVAILABLE, CheckStatus::Pass, started, &format!("{in_a_day} alert{plural} created in the last 24 hours and {in_a_week} in the last 7 days."))
    };
    made.with_details(json!({
        "createdLast24h": in_a_day,
        "createdLast7d": in_a_week,
        "hasMoreLast24h": day.next.is_some(),
        "hasMoreLast7d": week.next.is_some(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::with_header;
    use serde_json::Map;
    use std::collections::BTreeMap;

    #[test]
    fn defender_settings_hints_and_available_cover_all_error_branches() {
        let valid_guid = "11111111-1111-1111-1111-111111111111";
        for (tenant, client, cloud, secret) in [
            ("not valid tenant!", valid_guid, "public", "sec"),
            (valid_guid, "bad-guid", "public", "sec"),
            (valid_guid, valid_guid, "mars", "sec"),
            (valid_guid, valid_guid, "public", ""),
        ] {
            let mut config = Map::new();
            config.insert("tenantId".into(), json!(tenant));
            config.insert("clientId".into(), json!(client));
            config.insert("cloud".into(), json!(cloud));
            let mut secrets = Map::new();
            secrets.insert("clientSecret".into(), json!(secret));
            let s = ConnectorSettings {
                provider: Provider::MicrosoftDefenderXdr,
                config,
                secrets,
                alerting_only: false,
                blocking: None,
            };
            assert!(Settings::read(&s).is_err());
        }

        for (status, err_code) in [
            (401, "invalid_client"),
            (401, "unauthorized_client"),
            (400, "invalid_tenant"),
            (400, "invalid_scope"),
            (429, "other"),
            (503, "other"),
            (404, "other"),
            (418, "other"),
        ] {
            let refused = RefusedSignIn {
                status,
                error: err_code.to_owned(),
                codes: Vec::new(),
            };
            let _ = sign_in_hint(&refused);
        }

        for status in [400, 401, 403, 404, 429, 500, 418] {
            let resp = with_header(
                HttpResponse::new(status, String::new(), BTreeMap::new()),
                "retry-after",
                "30",
            );
            let _ = read_hint(&resp);
        }

        for err in [
            ConnectorError::new("a").with_status(403),
            ConnectorError::new("a").with_status(401),
            ConnectorError::new("a").with_status(429),
            ConnectorError::new("request did not complete"),
            ConnectorError::new("other"),
        ] {
            assert!(!read_remediation(&err).is_empty());
        }

        let empty_page = Page {
            alerts: Vec::new(),
            next: None,
        };
        assert_eq!(
            available(&empty_page, &empty_page, Instant::now()).status,
            CheckStatus::Warn
        );
        let more_page = Page {
            alerts: Vec::new(),
            next: Some("https://graph.microsoft.com/next".to_owned()),
        };
        let chk = available(&more_page, &more_page, Instant::now());
        assert_eq!(chk.status, CheckStatus::Pass);
        assert!(chk.message.contains("100+"));
    }
}
