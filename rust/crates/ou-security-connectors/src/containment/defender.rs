//! Microsoft Defender for Endpoint device isolation & read-back client
//! (`MicrosoftDefenderEndpointClient.ts`).
//!
//! - `POST {login}/{tenant}/oauth2/v2.0/token`
//! - `GET  {api}/api/machines?$filter=startswith(computerDnsName,'<host>')&$top=25`
//! - `GET  {api}/api/machineactions?$filter=machineId eq '<id>'&$top=50`
//! - `POST {api}/api/machines/{id}/isolate` (`{ Comment, IsolationType }`)
//! - `POST {api}/api/machines/{id}/unisolate` (`{ Comment }`)

use super::{encode_uri_component, odata_quoted_value, DefenderIsolationType};
use crate::response_http::{failure, send, REQUEST_TIMEOUT};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::ConnectorError;
use chrono::{DateTime, Utc};
use http::Method;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::fmt;
use std::sync::Arc;
use url::form_urlencoded;

#[derive(Debug, Clone, Copy)]
struct CloudEndpoints {
    login_host: &'static str,
    api_host: &'static str,
    resource: &'static str,
}

fn endpoints_for(cloud: &str) -> Option<CloudEndpoints> {
    match cloud {
        "public" => Some(CloudEndpoints {
            login_host: "https://login.microsoftonline.com",
            api_host: "https://api.security.microsoft.com",
            resource: "https://api.securitycenter.microsoft.com",
        }),
        "usgov" => Some(CloudEndpoints {
            login_host: "https://login.microsoftonline.us",
            api_host: "https://api-gov.securitycenter.microsoft.us",
            resource: "https://api-gov.securitycenter.microsoft.us",
        }),
        _ => None,
    }
}

/// Defender portal URL for a cloud.
pub fn portal_host_for_cloud(cloud: &str) -> &'static str {
    if cloud == "usgov" {
        "https://security.microsoft.us"
    } else {
        "https://security.microsoft.com"
    }
}

/// One Microsoft Defender machine record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefenderMachine {
    pub id: String,
    pub computer_dns_name: String,
}

/// Microsoft Defender for Endpoint isolation state from `machineactions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefenderIsolationState {
    pub is_isolated: bool,
    pub since: Option<DateTime<Utc>>,
}

/// Microsoft Defender for Endpoint client for device isolation & release.
pub struct DefenderResponseClient {
    endpoints: CloudEndpoints,
    tenant_id: String,
    client_id: String,
    client_secret: String,
    transport: Arc<dyn ConnectorTransport>,
    access_token: Mutex<Option<String>>,
}

impl fmt::Debug for DefenderResponseClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DefenderResponseClient")
            .field("api_host", &self.endpoints.api_host)
            .finish_non_exhaustive()
    }
}

impl DefenderResponseClient {
    /// Builds a client for Defender `cloud` (`"public"` or `"usgov"`).
    ///
    /// # Errors
    ///
    /// When `cloud` is not `"public"` or `"usgov"`.
    pub fn new(
        tenant_id: String,
        client_id: String,
        client_secret: String,
        cloud: &str,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, ConnectorError> {
        let Some(endpoints) = endpoints_for(cloud) else {
            return Err(ConnectorError::new(format!(
                "The connection's Microsoft cloud \"{cloud}\" is not one OneUptime knows."
            )));
        };
        Ok(Self {
            endpoints,
            tenant_id,
            client_id,
            client_secret,
            transport,
            access_token: Mutex::new(None),
        })
    }

    fn secrets(&self) -> Vec<String> {
        let token = self.access_token.lock().clone().unwrap_or_default();
        vec![self.client_secret.clone(), token]
    }

    async fn get_access_token(&self) -> Result<String, ConnectorError> {
        if let Some(token) = self.access_token.lock().clone() {
            return Ok(token);
        }
        let step = "Microsoft Defender token request";
        let url = format!(
            "{}/{}/oauth2/v2.0/token",
            self.endpoints.login_host,
            encode_uri_component(&self.tenant_id)
        );
        let scope = format!("{}/.default", self.endpoints.resource);
        let req = HttpRequest::new(Method::POST, url, REQUEST_TIMEOUT)
            .header("Accept", "application/json")
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_id", self.client_id.as_str()),
                ("client_secret", self.client_secret.as_str()),
                ("scope", scope.as_str()),
            ]);
        let secrets = self.secrets();
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let resp = send(self.transport.as_ref(), req, step, &secret_refs).await?;
        if !resp.is_success() {
            return Err(failure(step, &resp, &secret_refs, None));
        }
        let token = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| {
                v.get("access_token")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .filter(|t| !t.is_empty())
            .ok_or_else(|| ConnectorError::new(format!("{step} returned no access_token.")))?;
        *self.access_token.lock() = Some(token.clone());
        Ok(token)
    }

    async fn send_authenticated(
        &self,
        step: &str,
        method: Method,
        url: String,
        body: Option<String>,
    ) -> Result<HttpResponse, ConnectorError> {
        let token = self.get_access_token().await?;
        let mut req = HttpRequest::new(method, url, REQUEST_TIMEOUT)
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "application/json");
        if let Some(payload) = body {
            req = req.json(payload);
        }
        let secrets = self.secrets();
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        send(self.transport.as_ref(), req, step, &secret_refs).await
    }

    /// Finds machines matching `hostname` (exact DNS name or `<hostname>.<domain>`).
    pub async fn find_machines(
        &self,
        hostname: &str,
    ) -> Result<Vec<DefenderMachine>, ConnectorError> {
        let step = "Microsoft Defender device lookup";
        let host = hostname.trim().to_ascii_lowercase();
        let query = {
            let mut qs = form_urlencoded::Serializer::new(String::new());
            qs.append_pair(
                "$filter",
                &format!("startswith(computerDnsName,{})", odata_quoted_value(&host)),
            );
            qs.append_pair("$top", "25");
            qs.finish()
        };
        let url = format!("{}/api/machines?{query}", self.endpoints.api_host);
        let resp = self
            .send_authenticated(step, Method::GET, url, None)
            .await?;
        if resp.status == 404 {
            return Ok(Vec::new());
        }
        if !resp.is_success() {
            let secrets = self.secrets();
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            let hint = (resp.status == 403).then_some(
                "The app registration needs the WindowsDefenderATP permission Machine.Read.All, with admin consent.",
            );
            return Err(failure(step, &resp, &secret_refs, hint));
        }
        let items = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.get("value").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        let mut machines = Vec::new();
        let prefix = format!("{host}.");
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let id = obj
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let name = obj
                .get("computerDnsName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let lowered = name.to_ascii_lowercase();
            if !id.is_empty() && (lowered == host || lowered.starts_with(&prefix)) {
                machines.push(DefenderMachine {
                    id,
                    computer_dns_name: name,
                });
            }
        }
        Ok(machines)
    }

    /// Reads whether `machine_id` is currently isolated from its `machineactions`.
    pub async fn get_isolation(
        &self,
        machine_id: &str,
    ) -> Result<Option<DefenderIsolationState>, ConnectorError> {
        let step = "Microsoft Defender isolation lookup";
        let query = {
            let mut qs = form_urlencoded::Serializer::new(String::new());
            qs.append_pair(
                "$filter",
                &format!("machineId eq {}", odata_quoted_value(machine_id)),
            );
            qs.append_pair("$top", "50");
            qs.finish()
        };
        let url = format!("{}/api/machineactions?{query}", self.endpoints.api_host);
        let resp = self
            .send_authenticated(step, Method::GET, url, None)
            .await?;
        if !resp.is_success() {
            let secrets = self.secrets();
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            let hint = (resp.status == 403).then_some(
                "The app registration needs the WindowsDefenderATP permission Machine.Read.All, with admin consent.",
            );
            return Err(failure(step, &resp, &secret_refs, hint));
        }
        let items = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.get("value").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        let mut latest: Option<(bool, Option<DateTime<Utc>>, i64)> = None;
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let action_type = obj.get("type").and_then(Value::as_str).unwrap_or_default();
            let status = obj
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !matches!(action_type, "Isolate" | "Unisolate") || status != "Succeeded" {
                continue;
            }
            let when = obj
                .get("lastUpdateDateTimeUtc")
                .or_else(|| obj.get("creationDateTimeUtc"))
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            let at = when.map_or(0, |dt| dt.timestamp_millis());
            if latest.is_none_or(|(_, _, prev_at)| at > prev_at) {
                latest = Some((action_type == "Isolate", when, at));
            }
        }
        Ok(latest.map(|(is_isolated, since, _)| DefenderIsolationState { is_isolated, since }))
    }

    /// Isolates `machine_id` with `isolation_type` (`Full` or `Selective`).
    pub async fn isolate_machine(
        &self,
        machine_id: &str,
        isolation_type: DefenderIsolationType,
        comment: &str,
    ) -> Result<(), ConnectorError> {
        let step = "Microsoft Defender isolate";
        let url = format!(
            "{}/api/machines/{}/isolate",
            self.endpoints.api_host,
            encode_uri_component(machine_id)
        );
        let body = json!({
            "Comment": comment,
            "IsolationType": isolation_type.as_str(),
        })
        .to_string();
        let resp = self
            .send_authenticated(step, Method::POST, url, Some(body))
            .await?;
        if !resp.is_success() {
            let secrets = self.secrets();
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            let hint = (resp.status == 403).then_some(
                "The app registration needs the WindowsDefenderATP permission Machine.Isolate, with admin consent.",
            );
            return Err(failure(step, &resp, &secret_refs, hint));
        }
        Ok(())
    }

    /// Releases `machine_id` from isolation.
    pub async fn release_machine(
        &self,
        machine_id: &str,
        comment: &str,
    ) -> Result<(), ConnectorError> {
        let step = "Microsoft Defender release from isolation";
        let url = format!(
            "{}/api/machines/{}/unisolate",
            self.endpoints.api_host,
            encode_uri_component(machine_id)
        );
        let body = json!({ "Comment": comment }).to_string();
        let resp = self
            .send_authenticated(step, Method::POST, url, Some(body))
            .await?;
        if !resp.is_success() {
            let secrets = self.secrets();
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            let hint = (resp.status == 403).then_some(
                "The app registration needs the WindowsDefenderATP permission Machine.Isolate, with admin consent.",
            );
            return Err(failure(step, &resp, &secret_refs, hint));
        }
        Ok(())
    }
}
