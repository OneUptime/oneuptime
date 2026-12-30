//! Whether a connection that blocks with Defender may (`BlockingConnectionChecks.ts`), asked
//! without changing anything: the app registration's token says which permissions it was granted
//! on Defender for Endpoint, and OneUptime's indicators are listed, which says how many of the
//! tenant's it takes.

use super::Settings;
use crate::microsoft::{App, MicrosoftClient};
use crate::response_http::{count_in_words, describe_wait, REQUEST_TIMEOUT};
use crate::transport::{ConnectorTransport, HttpResponse};
use crate::{CheckStatus, ConnectorCheck, ConnectorError};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::Utc;
use http::Method;
use ou_http_kit::parse_retry_after;
use ou_security::log_parsers::helpers::read_string;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CHECK: (&str, &str) = ("block-permission", "Block with Microsoft Defender");
const PERMISSION: &str = "Ti.ReadWrite.All";
const REMEDIATION: &str = "In the Microsoft Entra admin center, open the app registration's API permissions, add the APIs my organization uses > WindowsDefenderATP application permission Ti.ReadWrite.All, and grant admin consent. Or turn off Block domains, addresses and files with Defender.";
const LIST: &str = "indicator list";
const PAGE_SIZE: usize = 10_000;
/// The most indicators a tenant holds.
const MAX_INDICATORS: usize = 15_000;
/// Upper bound on indicator pages read even if a page contains entries missing `"id"`.
const MAX_INDICATOR_PAGES: usize = 100;

/// Defender for Endpoint's API and what a token for it names, by cloud.
fn endpoint_of(cloud: &str) -> (&'static str, &'static str) {
    if cloud == "usgov" {
        (
            "https://api-gov.securitycenter.microsoft.us",
            "https://api-gov.securitycenter.microsoft.us",
        )
    } else {
        (
            "https://api.security.microsoft.com",
            "https://api.securitycenter.microsoft.com",
        )
    }
}

/// The permissions an access token says its app has: its `roles`. Its signature is Defender's to
/// check, so this only says what there is to ask for before it is asked.
fn roles_of(token: &str) -> Vec<String> {
    let payload = token.split('.').nth(1).unwrap_or("").trim_end_matches('=');
    URL_SAFE_NO_PAD
        .decode(payload)
        .ok()
        .and_then(|payload| serde_json::from_slice::<Value>(&payload).ok())
        .and_then(|claims| claims.get("roles")?.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

pub(super) fn skipped() -> ConnectorCheck {
    ConnectorCheck::skipped(CHECK.0, CHECK.1, "Skipped because authentication failed.")
}

fn refused(client: &MicrosoftClient, response: &HttpResponse) -> ConnectorError {
    if response.status == 429 {
        let wait = response
            .header("retry-after")
            .and_then(|after| parse_retry_after(after, Utc::now(), Duration::from_secs(3600)))
            .map(|wait| {
                format!(
                    ", and asked OneUptime to wait {}",
                    describe_wait(wait.as_secs_f64())
                )
            })
            .unwrap_or_default();
        return client.error(LIST, &format!("was throttled: Microsoft Defender takes 100 calls a minute and 1,500 an hour{wait}. OneUptime tries again later."));
    }
    let hint = match response.status {
        401 | 403 => "The app registration needs the WindowsDefenderATP application permission Ti.ReadWrite.All, with admin consent.",
        _ => "",
    };
    client.refused(LIST, response, hint)
}

/// How many indicators of OneUptime's the tenant holds.
async fn count_indicators(
    client: &MicrosoftClient,
    (host, resource): (&str, &str),
) -> Result<usize, ConnectorError> {
    let mut count = 0;
    let mut skip = 0;
    let mut pages = 0usize;
    loop {
        pages += 1;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("$filter", "application eq 'OneUptime'")
            .append_pair("$top", &PAGE_SIZE.to_string())
            .append_pair("$skip", &skip.to_string())
            .finish();
        let request = client.request(Method::GET, format!("{host}/api/indicators?{query}"));
        let response = client.ask(LIST, resource, request).await?;
        if !response.is_success() {
            return Err(refused(client, &response));
        }
        let page = client.values(LIST, client.object(LIST, &response)?)?;
        count += page
            .iter()
            .filter(|indicator| !read_string(indicator, "id").is_empty())
            .count();
        // A tenant holds no more than that, so a list that keeps going is not read for ever.
        if page.len() < PAGE_SIZE || count >= MAX_INDICATORS || pages >= MAX_INDICATOR_PAGES {
            return Ok(count.min(MAX_INDICATORS));
        }
        skip += PAGE_SIZE;
    }
}

/// The check, made once the connection has signed in.
pub(super) async fn check(
    transport: &Arc<dyn ConnectorTransport>,
    settings: &Settings,
) -> ConnectorCheck {
    let started = Instant::now();
    let app = App {
        login_host: settings.login_host,
        tenant_id: settings.tenant_id.clone(),
        client_id: settings.client_id.clone(),
        client_secret: settings.client_secret.clone(),
    };
    let client = MicrosoftClient::new(
        "Microsoft Defender",
        app,
        super::sign_in_hint,
        Arc::clone(transport),
        REQUEST_TIMEOUT,
    );
    let endpoint = endpoint_of(settings.cloud);
    let asked = async {
        let token = client.token(endpoint.1).await?;
        if !roles_of(&token).iter().any(|role| role == PERMISSION) {
            return Ok(None);
        }
        count_indicators(&client, endpoint).await.map(Some)
    };
    let made = |status, said: &str| ConnectorCheck::new(CHECK.0, CHECK.1, status, started, said);
    match asked.await {
        Ok(Some(count)) => made(
            CheckStatus::Pass,
            &format!("The app registration holds {PERMISSION}. OneUptime holds {} of the {} indicators a Defender tenant takes, the tenant's own included.", count_in_words(count), count_in_words(MAX_INDICATORS)),
        )
        .with_details(json!({ "oneUptimeIndicators": count, "tenantIndicatorLimit": MAX_INDICATORS })),
        Ok(None) => made(
            CheckStatus::Fail,
            &format!("The app registration does not hold {PERMISSION} on Microsoft Defender for Endpoint, so OneUptime cannot add the indicators that block what you block."),
        )
        .with_remediation(REMEDIATION),
        Err(error) => made(CheckStatus::Fail, error.message()).with_remediation(REMEDIATION),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{HttpRequest, TransportError};
    use async_trait::async_trait;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct IdlessPagesTransport {
        indicator_calls: AtomicUsize,
        page_body: String,
    }

    #[async_trait]
    impl ConnectorTransport for IdlessPagesTransport {
        async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
            if request.url.contains("/oauth2/v2.0/token") {
                return Ok(HttpResponse::new(
                    200,
                    json!({ "access_token": "tok", "expires_in": 3600 }).to_string(),
                    BTreeMap::new(),
                ));
            }
            self.indicator_calls.fetch_add(1, Ordering::SeqCst);
            Ok(HttpResponse::new(
                200,
                self.page_body.clone(),
                BTreeMap::new(),
            ))
        }
    }

    #[test]
    fn the_permissions_of_an_app_are_read_off_its_token() {
        let claims =
            URL_SAFE_NO_PAD.encode(r#"{"roles":["Ti.ReadWrite.All",7],"app":"OneUptime?>"}"#);
        assert_eq!(
            roles_of(&format!("header.{claims}.signature")),
            ["Ti.ReadWrite.All"]
        );
        for token in ["", "not-a-jwt", "a.b.c", "a.e30.c"] {
            assert!(roles_of(token).is_empty(), "{token}");
        }
    }

    #[tokio::test]
    async fn count_indicators_stops_at_max_pages_when_items_lack_id() -> Result<(), ConnectorError>
    {
        let value: Vec<Value> = (0..PAGE_SIZE).map(|_| json!({})).collect();
        let transport = Arc::new(IdlessPagesTransport {
            indicator_calls: AtomicUsize::new(0),
            page_body: json!({ "value": value }).to_string(),
        });
        let app = App {
            login_host: "login.microsoftonline.com",
            tenant_id: "tenant-1".to_string(),
            client_id: "client-1".to_string(),
            client_secret: "secret-1".to_string(),
        };
        let client = MicrosoftClient::new(
            "Microsoft Defender",
            app,
            super::super::sign_in_hint,
            transport.clone(),
            REQUEST_TIMEOUT,
        );
        let count = count_indicators(
            &client,
            (
                "https://api.security.microsoft.com",
                "https://api.security.microsoft.com",
            ),
        )
        .await?;
        assert_eq!(count, 0);
        assert_eq!(
            transport.indicator_calls.load(Ordering::SeqCst),
            MAX_INDICATOR_PAGES
        );
        Ok(())
    }
}
