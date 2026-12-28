//! Microsoft Sentinel's incidents (`MicrosoftSentinelConnector.ts`, `MicrosoftSentinelClient.ts`):
//! those of one Log Analytics workspace, listed by Azure Resource Manager
//! (<https://learn.microsoft.com/rest/api/securityinsights/incidents/list>) by when Sentinel
//! created them, oldest first. An incident is made when its rule runs, which can be long after
//! what it is about.

use crate::catalog::Provider;
use crate::microsoft::{
    is_guid, is_tenant, App, MicrosoftClient, RefusedSignIn, GOVERNMENT_LOGIN, PUBLIC_LOGIN,
};
use crate::ordered_read::{resume_point, OutOfOrder};
use crate::transport::{ConnectorTransport, HttpResponse};
use crate::{
    iso, setting_text, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSample,
    ConnectorSettings, FetchOptions, FetchResult, FetchWindow, SecurityEventConnector, TestOptions,
    TestResult,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use http::Method;
use ou_security::connector_normalizers::microsoft_sentinel as normalizer;
use ou_security::log_parsers::helpers::{parse_event_time, read_string, read_value};
use ou_security::log_parsers::json::JsObject;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};

const PRODUCT: &str = "Microsoft Sentinel";
const INCIDENTS: &str = "incidents list";
const API_VERSION: &str = "2024-03-01";
/// Azure allows 1,000: an incident is a few kilobytes, and an answer is read to a limit.
const PAGE_SIZE: usize = 50;
const CREATED: &str = "properties.createdTimeUtc";

const AUTHENTICATION: (&str, &str) = ("authentication", "Authenticate with Microsoft Entra");
const READ: (&str, &str) = ("read-permission", "Read incidents");
const AVAILABLE: (&str, &str) = ("detections-available", "Incidents available to import");

/// The connector.
#[derive(Debug)]
pub struct MicrosoftSentinelConnector {
    transport: Arc<dyn ConnectorTransport>,
}

struct Settings {
    tenant_id: String,
    client_id: String,
    client_secret: String,
    subscription_id: String,
    resource_group: String,
    workspace: String,
    login_host: &'static str,
    /// Azure Resource Manager.
    api_host: &'static str,
}

impl Settings {
    fn read(settings: &ConnectorSettings) -> Result<Self, ConnectorError> {
        let definition = Provider::MicrosoftSentinel.definition();
        let refuse = |key: &str, why: &str| {
            Err(ConnectorError::new(format!(
                "{} {why}",
                definition.field_title(key)
            )))
        };
        let given = |key: &str| setting_text(&settings.config, key);
        let guid = "must be a GUID such as 00000000-0000-0000-0000-000000000000.";
        let (login_host, api_host) = match given("cloud").to_lowercase().as_str() {
            "" | "public" => (PUBLIC_LOGIN, "https://management.azure.com"),
            "usgov" => (GOVERNMENT_LOGIN, "https://management.usgovcloudapi.net"),
            other => {
                return refuse(
                    "cloud",
                    &format!("must be \"public\" or \"usgov\"; received \"{other}\"."),
                )
            }
        };
        let settings = Self {
            tenant_id: given("tenantId"),
            client_id: given("clientId"),
            client_secret: setting_text(&settings.secrets, "clientSecret"),
            subscription_id: given("subscriptionId"),
            resource_group: given("resourceGroup"),
            workspace: given("workspaceName"),
            login_host,
            api_host,
        };
        let tenant = &settings.tenant_id;
        if !is_guid(tenant) && !(is_tenant(tenant) && tenant.contains('.')) {
            return refuse("tenantId", "must be the tenant GUID or a verified tenant domain such as contoso.onmicrosoft.com.");
        }
        if !is_guid(&settings.client_id) {
            return refuse("clientId", guid);
        }
        if !is_guid(&settings.subscription_id) {
            return refuse("subscriptionId", guid);
        }
        let group = &settings.resource_group;
        let is_group = (1..=90).contains(&group.len())
            && group.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'(' | b')')
            })
            && !group.ends_with('.');
        if !is_group {
            return refuse("resourceGroup", "must be 1-90 characters of letters, digits, underscores, hyphens, periods or parentheses and must not end with a period.");
        }
        let workspace = &settings.workspace;
        let is_workspace = (3..=90).contains(&workspace.len())
            && workspace
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !workspace.starts_with('-')
            && !workspace.ends_with('-');
        if !is_workspace {
            return refuse("workspaceName", "must be 3-90 letters, digits or hyphens, starting and ending with a letter or digit.");
        }
        if settings.client_secret.is_empty() {
            return refuse("clientSecret", "is required.");
        }
        Ok(settings)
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

    /// The first page of the incidents created from `start` up to, but not at, `end`.
    fn incidents_url(&self, start: DateTime<Utc>, end: DateTime<Utc>, size: usize) -> String {
        let filter = format!(
            "(properties/createdTimeUtc ge {}) and (properties/createdTimeUtc lt {})",
            iso(start),
            iso(end)
        );
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("api-version", API_VERSION)
            .append_pair("$filter", &filter)
            .append_pair("$orderby", "properties/createdTimeUtc asc")
            .append_pair("$top", &size.to_string())
            .finish();
        format!(
            "{}/subscriptions/{}/resourceGroups/{}/providers/Microsoft.OperationalInsights/workspaces/{}/providers/Microsoft.SecurityInsights/incidents?{query}",
            self.api_host, self.subscription_id, self.resource_group, self.workspace
        )
    }
}

fn sign_in_hint(refused: &RefusedSignIn) -> &'static str {
    if refused.is_of_the_secret() {
        "Microsoft Entra rejected the client secret. It is wrong, expired, or belongs to a different app registration; create a new secret under Certificates & secrets and update the connection."
    } else if refused.is_of_the_app() {
        "The Application (client) ID was not found in this tenant. Check the Directory (tenant) ID and Application (client) ID on the app registration's Overview page."
    } else if refused.is_of_the_tenant() || refused.status == 404 {
        "The Directory (tenant) ID does not name an existing tenant. Copy it from the app registration's Overview page."
    } else {
        match refused.status {
            400 | 401 => "Microsoft Entra refused the client-credentials request. Check the Directory (tenant) ID, Application (client) ID and client secret.",
            429 => "Microsoft Entra is throttling token requests; the next poll retries.",
            500.. => "Microsoft Entra reported a server-side problem; the next poll retries.",
            _ => "",
        }
    }
}

/// What a refused read of incidents most likely means.
fn read_hint(response: &HttpResponse) -> &'static str {
    let is_forbidden = response
        .json_object()
        .is_some_and(|body| read_string(body, "error.code") == "AuthorizationFailed");
    match response.status {
        401 => "Azure Resource Manager rejected the access token. The token was issued for the wrong cloud or the app registration was removed; confirm the Cloud setting matches where the workspace lives.",
        status if status == 403 || is_forbidden => "The app registration is not allowed to read incidents. Assign it the Microsoft Sentinel Reader role on the resource group that contains the workspace (Access control (IAM) > Add role assignment) and wait a few minutes for the assignment to propagate.",
        404 => "No workspace matched Subscription ID, Resource group and Workspace name, or Microsoft Sentinel is not enabled on it. Copy the values from the workspace's Overview page in the Azure portal.",
        429 => "Azure Resource Manager is throttling requests for this subscription; the next poll retries.",
        500.. => "Azure Resource Manager reported a server-side problem; the next poll retries.",
        400 => "Azure Resource Manager rejected the query. Report this message to OneUptime support; the incidents request is built by the connector, not from your settings.",
        _ => "",
    }
}

/// A page of incidents, and the address of the next one.
struct Page {
    incidents: Vec<JsObject>,
    next: Option<String>,
}

async fn page_at(
    client: &MicrosoftClient,
    api_host: &str,
    url: String,
) -> Result<Page, ConnectorError> {
    let request = client.request(Method::GET, url);
    let response = client.ask(INCIDENTS, api_host, request).await?;
    if !response.is_success() {
        return Err(client.refused(INCIDENTS, &response, read_hint(&response)));
    }
    let body = client.object(INCIDENTS, &response)?;
    // The link carries the whole query, where it got to included.
    let next = Some(read_string(body, "nextLink"))
        .map(|link| link.trim().to_owned())
        .filter(|link| !link.is_empty())
        .map(|link| client.followed(INCIDENTS, api_host, &link))
        .transpose()?;
    Ok(Page {
        incidents: client.values(INCIDENTS, body)?,
        next,
    })
}

fn sign_in_remediation(error: &ConnectorError) -> &'static str {
    match error.status() {
        None if error.message().contains("did not complete") => "Microsoft Entra did not answer in time. Check outbound HTTPS access from the OneUptime app and worker processes to login.microsoftonline.com (or login.microsoftonline.us for Azure Government) and test again.",
        Some(429) => "Microsoft Entra is throttling this app registration. Wait a minute and test again.",
        Some(500..) => "Microsoft Entra reported a server-side problem. Test again in a few minutes; polling retries on its own.",
        _ => "Open the app registration in Microsoft Entra admin center and compare its Directory (tenant) ID and Application (client) ID with the connection, then create a new client secret under Certificates & secrets and paste the secret VALUE (not the secret ID) into the connection. Check that Cloud matches where the tenant lives.",
    }
}

fn read_remediation(error: &ConnectorError) -> &'static str {
    match error.status() {
        None if error.message().contains("did not complete") => "Azure Resource Manager did not answer in time. Check outbound HTTPS access from the OneUptime app and worker processes to management.azure.com (or management.usgovcloudapi.net for Azure Government) and test again.",
        Some(403) => "Grant the app registration the Microsoft Sentinel Reader role on the resource group that contains the Log Analytics workspace: Azure portal > resource group > Access control (IAM) > Add role assignment > Microsoft Sentinel Reader > Members: select the app registration. Role assignments can take a few minutes to apply.",
        Some(404) => "Check Subscription ID, Resource group and Workspace name against the workspace's Overview page in the Azure portal, and confirm Microsoft Sentinel is enabled on that workspace.",
        Some(401) => "The token was accepted by Microsoft Entra but refused by Azure Resource Manager. Confirm the Cloud setting matches the cloud that hosts the workspace, then test again.",
        Some(429) => "Azure Resource Manager is throttling requests for this subscription. Wait a minute and test again.",
        Some(500..) => "Azure Resource Manager reported a server-side problem. Test again in a few minutes; polling retries on its own.",
        _ => "Read the message: it names the step that failed and the response Azure returned. Correct the setting it points at and test again.",
    }
}

#[async_trait]
impl SecurityEventConnector for MicrosoftSentinelConnector {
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
            Err(error) => stopped_at(
                AUTHENTICATION,
                Instant::now(),
                &error,
                "Correct the highlighted setting and test again. Nothing was contacted.",
                "Skipped because the configuration is not usable.",
            )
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
        let mut incidents: Vec<JsObject> = Vec::new();
        // Pages are what the bound on requests is for: a token is a cost of its own, which would
        // take a page from a poll that has few.
        let mut pages = 0;
        let mut next = Some(parsed.incidents_url(window.start, window.end, PAGE_SIZE));
        let mut stopped = None;
        while let Some(url) = next {
            if pages >= options.max_requests.max(1) {
                stopped = Some(format!(
                    "{pages} incidents requests (the per-run request limit)"
                ));
                break;
            }
            let page = page_at(&client, parsed.api_host, url).await?;
            pages += 1;
            let room = options.max_events.max(1).saturating_sub(incidents.len());
            let is_cut = page.incidents.len() > room;
            incidents.extend(page.incidents.into_iter().take(room));
            next = page.next;
            if is_cut || (next.is_some() && incidents.len() >= options.max_events.max(1)) {
                stopped = Some(format!(
                    "{} incidents (the per-run record limit)",
                    incidents.len()
                ));
                break;
            }
        }

        let mut result = FetchResult {
            fetched_count: incidents.len() as u64,
            complete: stopped.is_none(),
            // Node counts the incidents requests alone here, the token's not among them.
            request_count: pages,
            ..FetchResult::default()
        };
        for incident in &incidents {
            if !normalizer::is_recognized(incident) {
                result.rejected_count += 1;
                continue;
            }
            let event = normalizer::normalize(incident);
            if result.samples.len() < options.sample_limit {
                let said = |path: &str| Some(read_string(incident, path)).filter(|s| !s.is_empty());
                result.samples.push(ConnectorSample {
                    id: event.event_uid.clone(),
                    title: event.message.clone(),
                    severity: event.severity_name.clone(),
                    created_time: said(CREATED),
                    // When what it is about happened, so a person sees how far behind it was made.
                    event_time: said("properties.firstActivityTimeUtc")
                        .or_else(|| Some(iso(event.time))),
                    is_alert: None,
                });
            }
            result.events.push(event);
        }
        if let Some(at) = stopped {
            let why = format!("Stopped after {at} before reading the whole window.");
            let created = incidents
                .iter()
                .map(|incident| parse_event_time(read_value(incident, CREATED)));
            match resume_point(created, window) {
                Ok(Some(at)) => {
                    result.resume_after = Some(at);
                    result.warnings.push(format!("{why} Incidents are read oldest first; every incident created before {} was read.", iso(at)));
                }
                Ok(None) => result.warnings.push(why),
                Err(OutOfOrder) => {
                    result.warnings.push(why);
                    result.warnings.push("Microsoft Sentinel returned incidents out of creation-time order, so this run cannot name a point to resume from.".to_owned());
                }
            }
        }
        Ok(result)
    }
}

impl MicrosoftSentinelConnector {
    /// The connector, asking Microsoft through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }
}

fn check(step: (&str, &str), status: CheckStatus, started: Instant, said: &str) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, status, started, said)
}

/// The check that failed, and those after it, skipped.
fn stopped_at(
    step: (&str, &str),
    started: Instant,
    error: &ConnectorError,
    remediation: &str,
    why_skipped: &str,
) -> Vec<ConnectorCheck> {
    let mut checks = vec![
        check(step, CheckStatus::Fail, started, error.message()).with_remediation(remediation)
    ];
    let later = [AUTHENTICATION, READ, AVAILABLE];
    checks.extend(
        later
            .iter()
            .skip_while(|later| later.0 != step.0)
            .skip(1)
            .map(|later| ConnectorCheck::skipped(later.0, later.1, why_skipped)),
    );
    checks
}

/// Signing in, one incident read, and how many there are, each asked once the one before passed.
async fn checks_of(client: &MicrosoftClient, parsed: &Settings) -> Vec<ConnectorCheck> {
    let started = Instant::now();
    if let Err(error) = client.token(parsed.api_host).await {
        let why = "Skipped because authentication failed.";
        return stopped_at(
            AUTHENTICATION,
            started,
            &error,
            sign_in_remediation(&error),
            why,
        );
    }
    let mut checks = vec![check(AUTHENTICATION, CheckStatus::Pass, started, "Microsoft Entra issued an access token for Azure Resource Manager with the app registration's client secret.")];

    let now = Utc::now();
    let first_page = |days: i64, size: usize| {
        let url = parsed.incidents_url(now - Duration::days(days), now, size);
        page_at(client, parsed.api_host, url)
    };
    let started = Instant::now();
    match first_page(1, 1).await {
        Ok(page) => {
            let said = if page.incidents.is_empty() {
                "The workspace answered an incidents query (no incident was created in the last 24 hours); the app registration can read incidents."
            } else {
                "The workspace answered an incidents query; the app registration can read incidents."
            };
            checks.push(
                check(READ, CheckStatus::Pass, started, said).with_details(json!({
                    "workspaceName": parsed.workspace,
                    "sampleIncidentCount": page.incidents.len(),
                })),
            );
        }
        Err(error) => {
            let why = "Skipped because incidents could not be read.";
            checks.extend(stopped_at(
                READ,
                started,
                &error,
                read_remediation(&error),
                why,
            ));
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
    match counted.await {
        Ok((day, week)) => checks.push(available(&day, &week, started)),
        Err(error) => {
            checks.extend(stopped_at(
                AVAILABLE,
                started,
                &error,
                read_remediation(&error),
                "",
            ));
        }
    }
    checks
}

/// What there is to import. One page is read of each, so a workspace with more has "50+".
fn available(day: &Page, week: &Page, started: Instant) -> ConnectorCheck {
    let label = |page: &Page| {
        let more = if page.next.is_some() { "+" } else { "" };
        format!("{}{more}", page.incidents.len())
    };
    let (in_a_day, in_a_week) = (label(day), label(week));
    let made = if in_a_day == "0" && in_a_week == "0" {
        check(AVAILABLE, CheckStatus::Warn, started, "No incidents were created in the last 7 days. Polling will import new incidents as Microsoft Sentinel creates them.")
            .with_remediation("Confirm that analytics rules are enabled on this workspace and are producing incidents (Microsoft Sentinel > Incidents). A quiet workspace is not a connector fault.")
    } else {
        let plural = if in_a_day == "1" { "" } else { "s" };
        check(AVAILABLE, CheckStatus::Pass, started, &format!("{in_a_day} incident{plural} created in the last 24 hours and {in_a_week} in the last 7 days."))
    };
    made.with_details(json!({
        "createdLast24h": day.incidents.len(),
        "hasMoreLast24h": day.next.is_some(),
        "createdLast7d": week.incidents.len(),
        "hasMoreLast7d": week.next.is_some(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;
    use std::collections::BTreeMap;

    #[test]
    fn sentinel_validation_hints_and_remediations_cover_all_branches() {
        let g = "11111111-1111-1111-1111-111111111111";
        for (tenant, client, sub, rg, ws, secret) in [
            ("bad", g, g, "rg", "ws-1", "s"),
            (g, "bad", g, "rg", "ws-1", "s"),
            (g, g, "bad", "rg", "ws-1", "s"),
            (g, g, g, "bad.", "ws-1", "s"),
            (g, g, g, "rg", "-bad", "s"),
            (g, g, g, "rg", "ws-1", ""),
        ] {
            let mut config = Map::new();
            config.insert("tenantId".into(), json!(tenant));
            config.insert("clientId".into(), json!(client));
            config.insert("subscriptionId".into(), json!(sub));
            config.insert("resourceGroup".into(), json!(rg));
            config.insert("workspaceName".into(), json!(ws));
            let mut secrets = Map::new();
            secrets.insert("clientSecret".into(), json!(secret));
            let s = ConnectorSettings {
                provider: Provider::MicrosoftSentinel,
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
            (404, "other"),
            (400, "other"),
            (429, "other"),
            (500, "other"),
            (418, "other"),
        ] {
            let _ = sign_in_hint(&RefusedSignIn {
                status,
                error: err_code.to_owned(),
                codes: Vec::new(),
            });
        }

        for status in [400, 401, 403, 404, 429, 500, 418] {
            let resp = HttpResponse::new(status, String::new(), BTreeMap::new());
            let _ = read_hint(&resp);
        }

        for err in [
            ConnectorError::new("did not complete"),
            ConnectorError::new("a").with_status(429),
            ConnectorError::new("a").with_status(503),
            ConnectorError::new("a").with_status(401),
            ConnectorError::new("a").with_status(403),
            ConnectorError::new("a").with_status(404),
        ] {
            assert!(!sign_in_remediation(&err).is_empty());
            assert!(!read_remediation(&err).is_empty());
        }

        let empty = Page {
            incidents: Vec::new(),
            next: None,
        };
        assert_eq!(
            available(&empty, &empty, Instant::now()).status,
            CheckStatus::Warn
        );
        let one = Page {
            incidents: vec![JsObject::new()],
            next: Some("https://management.azure.com/next".to_owned()),
        };
        assert_eq!(
            available(&one, &one, Instant::now()).status,
            CheckStatus::Pass
        );
    }
}
