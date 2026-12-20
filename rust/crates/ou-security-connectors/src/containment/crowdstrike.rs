//! CrowdStrike Falcon host containment & read-back client (`CrowdStrikeFalconResponseClient.ts`).
//!
//! - `POST {base}/oauth2/token`
//! - `GET  {base}/devices/queries/devices/v1?filter=hostname:'<host>'&limit=10`
//! - `GET  {base}/devices/entities/devices/v2?ids=...`
//! - `POST {base}/devices/entities/devices-actions/v2?action_name=contain`
//! - `POST {base}/devices/entities/devices-actions/v2?action_name=lift_containment`

use crate::crowdstrike_falcon::CLOUDS;
use crate::response_http::{failure, send, REQUEST_TIMEOUT};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::ConnectorError;
use http::Method;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::fmt;
use std::sync::Arc;
use url::form_urlencoded;

const DEVICE_QUERY_LIMIT: usize = 10;

/// Falcon console URL for each cloud (`FALCON_CONSOLES`).
pub fn falcon_console_url(cloud: &str) -> Option<&'static str> {
    match cloud {
        "us-1" => Some("https://falcon.crowdstrike.com"),
        "us-2" => Some("https://falcon.us-2.crowdstrike.com"),
        "eu-1" => Some("https://falcon.eu-1.crowdstrike.com"),
        "us-gov-1" => Some("https://falcon.laggar.gcw.crowdstrike.com"),
        _ => None,
    }
}

/// FQL string literal: backslashes and single quotes escaped (`falconQuotedValue`).
pub fn falcon_quoted_value(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
    format!("'{escaped}'")
}

/// Falcon API base URL for `cloud`.
pub fn base_url_for_cloud(cloud: &str) -> Option<String> {
    CLOUDS
        .iter()
        .find(|(name, _)| *name == cloud)
        .map(|(_, host)| format!("https://{host}"))
}

/// One Falcon device's containment status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FalconDeviceStatus {
    pub id: String,
    pub status: String,
}

/// CrowdStrike Falcon Hosts response client.
pub struct CrowdStrikeResponseClient {
    base_url: String,
    client_id: String,
    client_secret: String,
    transport: Arc<dyn ConnectorTransport>,
    access_token: Mutex<Option<String>>,
}

impl fmt::Debug for CrowdStrikeResponseClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CrowdStrikeResponseClient")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl CrowdStrikeResponseClient {
    /// Builds a client for Falcon `cloud`.
    ///
    /// # Errors
    ///
    /// When `cloud` is not a recognized CrowdStrike cloud.
    pub fn new(
        cloud: &str,
        client_id: String,
        client_secret: String,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, ConnectorError> {
        let Some(base_url) = base_url_for_cloud(cloud) else {
            return Err(ConnectorError::new(format!(
                "The connection's Falcon cloud \"{cloud}\" is not one OneUptime knows."
            )));
        };
        Ok(Self {
            base_url,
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
        let step = "CrowdStrike Falcon token request";
        let req = HttpRequest::new(
            Method::POST,
            format!("{}/oauth2/token", self.base_url),
            REQUEST_TIMEOUT,
        )
        .header("Accept", "application/json")
        .form(&[
            ("client_id", self.client_id.as_str()),
            ("client_secret", self.client_secret.as_str()),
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

    /// Looks up up to 10 Falcon device IDs matching `hostname`.
    pub async fn find_device_ids(&self, hostname: &str) -> Result<Vec<String>, ConnectorError> {
        let step = "CrowdStrike Falcon device lookup";
        let query = {
            let mut qs = form_urlencoded::Serializer::new(String::new());
            qs.append_pair(
                "filter",
                &format!("hostname:{}", falcon_quoted_value(hostname)),
            );
            qs.append_pair("limit", &DEVICE_QUERY_LIMIT.to_string());
            qs.finish()
        };
        let url = format!("{}/devices/queries/devices/v1?{query}", self.base_url);
        let resp = self
            .send_authenticated(step, Method::GET, url, None)
            .await?;
        if !resp.is_success() {
            let secrets = self.secrets();
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            let hint = (resp.status == 403)
                .then_some("The connection's API client needs the Hosts: Read scope.");
            return Err(failure(step, &resp, &secret_refs, hint));
        }
        let ids = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.get("resources").and_then(Value::as_array).cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
            .collect();
        Ok(ids)
    }

    /// Reads current network containment statuses for `device_ids`.
    pub async fn get_containment_statuses(
        &self,
        device_ids: &[String],
    ) -> Result<Vec<FalconDeviceStatus>, ConnectorError> {
        if device_ids.is_empty() {
            return Ok(Vec::new());
        }
        let step = "CrowdStrike Falcon device details";
        let query = {
            let mut qs = form_urlencoded::Serializer::new(String::new());
            for id in device_ids.iter().take(DEVICE_QUERY_LIMIT) {
                qs.append_pair("ids", id);
            }
            qs.finish()
        };
        let url = format!("{}/devices/entities/devices/v2?{query}", self.base_url);
        let resp = self
            .send_authenticated(step, Method::GET, url, None)
            .await?;
        if !resp.is_success() {
            let secrets = self.secrets();
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            let hint = (resp.status == 403)
                .then_some("The connection's API client needs the Hosts: Read scope.");
            return Err(failure(step, &resp, &secret_refs, hint));
        }
        let mut out = Vec::new();
        let resources = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.get("resources").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        for item in resources {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(id) = obj
                .get("device_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let status = obj
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            out.push(FalconDeviceStatus {
                id: id.to_owned(),
                status,
            });
        }
        Ok(out)
    }

    /// Network-contains `device_ids`.
    pub async fn contain_devices(&self, device_ids: &[String]) -> Result<(), ConnectorError> {
        self.send_device_action(
            "CrowdStrike Falcon contain",
            "contain",
            device_ids,
            "The connection's API client needs the Hosts: Write scope to contain hosts.",
        )
        .await
    }

    /// Lifts network containment on `device_ids`.
    pub async fn lift_containment(&self, device_ids: &[String]) -> Result<(), ConnectorError> {
        self.send_device_action(
            "CrowdStrike Falcon lift containment",
            "lift_containment",
            device_ids,
            "The connection's API client needs the Hosts: Write scope to lift containment.",
        )
        .await
    }

    async fn send_device_action(
        &self,
        step: &str,
        action_name: &str,
        device_ids: &[String],
        scope_hint: &str,
    ) -> Result<(), ConnectorError> {
        let url = format!(
            "{}/devices/entities/devices-actions/v2?action_name={action_name}",
            self.base_url
        );
        let body = json!({ "ids": device_ids }).to_string();
        let resp = self
            .send_authenticated(step, Method::POST, url, Some(body))
            .await?;
        if !resp.is_success() {
            let secrets = self.secrets();
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            let hint = (resp.status == 403).then_some(scope_hint);
            return Err(failure(step, &resp, &secret_refs, hint));
        }
        Ok(())
    }
}
