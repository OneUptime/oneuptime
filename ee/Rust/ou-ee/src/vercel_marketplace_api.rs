//! The calls OneUptime Cloud makes to Vercel for an installation, with the access
//! token Vercel gave it when the team installed OneUptime
//! (`ee/Server/CloudMarketplace/Vercel/VercelMarketplaceAPI.ts`,
//! <https://vercel.com/docs/integrations/create-integration/marketplace-api/reference/vercel>):
//! the running totals of the current billing period, and the invoice at its end, which
//! Vercel charges to the team's card; "this resource changed", so Vercel reads it again;
//! and deleting a resource whose OneUptime project was deleted. Amounts are USD as
//! decimal strings with two decimals (`"12.30"`), as Vercel's billing API takes them.

use crate::marketplace_api::{
    is_retryable_status, is_success, parse_json_object, send_marketplace_request, summarize,
    MarketplaceApiError,
};
use ou_notifications::email_providers::encode_uri_component;
use reqwest::{Client, Method};
use serde_json::{json, Map, Value};
use std::fmt;

/// Vercel's API.
pub const VERCEL_API_URL: &str = "https://api.vercel.com";

/// The installation a call is for, and the token it is made with
/// (`VercelInstallationCredentials`).
#[derive(Clone, PartialEq, Eq)]
pub struct VercelCredentials {
    /// Vercel's ID for the installation (`icfg_...`).
    pub installation_id: String,
    /// The token Vercel gave OneUptime for it.
    pub access_token: String,
}

/// Never prints the token.
impl fmt::Debug for VercelCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VercelCredentials")
            .field("installation_id", &self.installation_id)
            .finish_non_exhaustive()
    }
}

/// What Vercel made of an invoice (`VercelInvoiceResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VercelInvoiceResult {
    /// Vercel's ID for it, when it said one.
    pub invoice_id: Option<String>,
    /// Vercel already has an invoice with this external ID: it was sent before.
    pub is_duplicate: bool,
}

/// Vercel's API, as a marketplace provider calls it (`VercelMarketplaceAPI`).
#[derive(Debug, Clone)]
pub struct VercelMarketplaceApi {
    http: Client,
    base_url: String,
}

impl VercelMarketplaceApi {
    /// The client, sending to Vercel.
    pub fn new(http: Client) -> Self {
        Self {
            http,
            base_url: VERCEL_API_URL.to_string(),
        }
    }

    /// The same client, sending to `base_url` (tests).
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    /// Running totals of the period so far (`submitBillingData`): shown to the team,
    /// charging nothing.
    pub async fn submit_billing_data(
        &self,
        installation: &VercelCredentials,
        data: &Value,
    ) -> Result<(), MarketplaceApiError> {
        self.call(installation, Method::POST, "/billing", Some(data))
            .await
            .map(|_| ())
    }

    /// The invoice for a period, which Vercel charges (`submitInvoice`). An invoice
    /// Vercel already has - this one was sent before, and its answer was lost - is not an
    /// error: it was sent.
    pub async fn submit_invoice(
        &self,
        installation: &VercelCredentials,
        invoice: &Value,
    ) -> Result<VercelInvoiceResult, MarketplaceApiError> {
        match self
            .call(
                installation,
                Method::POST,
                "/billing/invoices",
                Some(invoice),
            )
            .await
        {
            Ok(answer) => Ok(VercelInvoiceResult {
                invoice_id: answer
                    .get("invoiceId")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                is_duplicate: false,
            }),
            Err(err) if err.status == Some(409) => Ok(VercelInvoiceResult {
                invoice_id: None,
                is_duplicate: true,
            }),
            Err(err) => Err(err),
        }
    }

    /// The installation is being deleted, and its final invoice is sent: Vercel may let
    /// it go (`finalizeBilling`).
    pub async fn finalize_billing(
        &self,
        installation: &VercelCredentials,
    ) -> Result<(), MarketplaceApiError> {
        self.call(installation, Method::POST, "/billing/finalize", None)
            .await
            .map(|_| ())
    }

    /// Something about the resource changed in OneUptime: Vercel reads it again
    /// (`sendResourceUpdated`).
    pub async fn send_resource_updated(
        &self,
        installation: &VercelCredentials,
        resource_id: &str,
    ) -> Result<(), MarketplaceApiError> {
        let event = json!({ "event": { "type": "resource.updated", "resourceId": resource_id } });
        self.call(installation, Method::POST, "/events", Some(&event))
            .await
            .map(|_| ())
    }

    /// The resource's OneUptime project was deleted: the resource is deleted on Vercel too
    /// (`deleteResource`). One Vercel no longer has is gone already.
    pub async fn delete_resource(
        &self,
        installation: &VercelCredentials,
        resource_id: &str,
    ) -> Result<(), MarketplaceApiError> {
        let path = format!("/resources/{}", encode_uri_component(resource_id));
        match self.call(installation, Method::DELETE, &path, None).await {
            Err(err) if err.is_not_found() => Ok(()),
            answer => answer.map(|_| ()),
        }
    }

    /// The domain a Vercel project's production deployment is served on
    /// (`getProductionDomain`): a verified production domain that is not a redirect, the
    /// team's own before a `.vercel.app` one. `None` while it has none yet.
    pub async fn production_domain(
        &self,
        installation: &VercelCredentials,
        vercel_project_id: &str,
    ) -> Result<Option<String>, MarketplaceApiError> {
        let path = format!(
            "/v9/projects/{}/domains?production=true&verified=true&redirects=false&order=ASC&limit=100",
            encode_uri_component(vercel_project_id)
        );
        let answer = self
            .send(Some(&installation.access_token), Method::GET, &path, None)
            .await?;
        Ok(production_domain_of(&answer))
    }

    /// One call about the installation, its JSON answer, `{}` for none; an answer that is
    /// not a success is an error.
    async fn call(
        &self,
        installation: &VercelCredentials,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Map<String, Value>, MarketplaceApiError> {
        let path = format!(
            "/v1/installations/{}{path}",
            encode_uri_component(&installation.installation_id)
        );
        self.send(Some(&installation.access_token), method, &path, body)
            .await
    }

    /// The ID token Vercel gives for the one-time `code` of a sign-in from Vercel
    /// (`exchangeSsoCode`): the integration's client authenticates the exchange.
    pub async fn exchange_sso_code(
        &self,
        client_id: &str,
        client_secret: &str,
        code: &str,
        state: Option<&str>,
    ) -> Result<String, MarketplaceApiError> {
        let mut body = json!({
            "grant_type": "authorization_code",
            "code": code,
            "client_id": client_id,
            "client_secret": client_secret,
        });
        if let Some(state) = state {
            body["state"] = json!(state);
        }
        let answer = self
            .send(
                None,
                Method::POST,
                "/v1/integrations/sso/token",
                Some(&body),
            )
            .await?;
        answer
            .get("id_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                MarketplaceApiError::new(
                    "Vercel did not return an ID token for the sign-in code.",
                    Some(200),
                    false,
                )
            })
    }

    /// One call to `path` of Vercel's API, with the installation's token where it has one.
    async fn send(
        &self,
        access_token: Option<&str>,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Map<String, Value>, MarketplaceApiError> {
        let mut request = self
            .http
            .request(method.clone(), format!("{}{path}", self.base_url))
            .header("Accept", "application/json");
        if let Some(access_token) = access_token {
            request = request.header("Authorization", format!("Bearer {access_token}"));
        }
        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let response = send_marketplace_request(request).await.map_err(|reason| {
            MarketplaceApiError::new(format!("Vercel could not be reached: {reason}"), None, true)
        })?;
        let answer = parse_json_object(&response.body).unwrap_or_default();
        if is_success(response.status) {
            return Ok(answer);
        }
        let code = answer
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let summary = summarize(&response.body);
        Err(MarketplaceApiError::new(
            format!(
                "Vercel answered {method} {path} with HTTP {}: {summary}",
                response.status
            ),
            Some(response.status),
            is_retryable_status(response.status),
        )
        .with_body(summary)
        .with_code(code))
    }
}

/// The production domain in Vercel's list of a project's domains (`getProductionDomain`):
/// verified, not a redirect, the team's own before a `.vercel.app` one.
fn production_domain_of(answer: &Map<String, Value>) -> Option<String> {
    let names: Vec<String> = answer
        .get("domains")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|domain| domain["verified"] != json!(false))
        .filter(|domain| domain["redirect"].as_str().is_none_or(str::is_empty))
        .filter_map(|domain| domain["name"].as_str().filter(|name| !name.is_empty()))
        .map(str::to_lowercase)
        .collect();
    let own = names.iter().find(|name| !name.ends_with(".vercel.app"));
    own.or(names.first()).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_projects_production_domain_is_its_own_verified_one_before_vercels() {
        let of = |domains: Value| {
            production_domain_of(
                &json!({ "domains": domains })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            )
        };
        assert_eq!(
            of(json!([
                { "name": "web.vercel.app", "verified": true },
                { "name": "WWW.Acme.test", "redirect": "acme.test" },
                { "name": "unverified.acme.test", "verified": false },
                { "name": "Acme.test", "verified": true, "redirect": null },
            ])),
            Some("acme.test".to_string())
        );
        assert_eq!(
            of(json!([{ "name": "web.vercel.app" }, { "name": "" }, 7])),
            Some("web.vercel.app".to_string())
        );
        assert_eq!(of(json!([])), None);
        assert_eq!(production_domain_of(&Map::new()), None);
    }

    #[tokio::test]
    async fn vercel_not_reached_is_said_and_asked_again_later(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // A port nothing listens on.
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let origin = format!("http://{}", listener.local_addr()?);
        drop(listener);
        let api = VercelMarketplaceApi::new(Client::new()).with_base_url(origin);
        let credentials = VercelCredentials {
            installation_id: "icfg_1".to_string(),
            access_token: "the-token".to_string(),
        };
        let printed = format!("{credentials:?}");
        assert!(printed.contains("icfg_1") && !printed.contains("the-token"));
        let err = api
            .finalize_billing(&credentials)
            .await
            .err()
            .ok_or("Vercel was reached")?;
        assert!(
            err.message.starts_with("Vercel could not be reached: "),
            "{}",
            err.message
        );
        assert_eq!(err.status, None);
        assert!(err.is_retryable);
        Ok(())
    }
}
