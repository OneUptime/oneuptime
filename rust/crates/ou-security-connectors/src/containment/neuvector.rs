//! NeuVector controller container/pod quarantine & release client (`NeuVectorResponseClient.ts`).
//!
//! - Auth: `X-Auth-Apikey: <name>:<secret>` or `POST /v1/auth` -> `X-Auth-Token` (always closed
//!   with `DELETE /v1/auth` via [`NeuVectorResponseClient::close`]).
//! - Lookup:
//!   - 12–64 hex container ID -> `GET /v1/workload/{id}`, following `share_ns_with` to parent pod.
//!   - `[namespace/]name` -> `GET /v1/workload?brief=true&view=pod[&f_domain=ns]`, matching pod
//!     or child names; refuses ambiguous bare names across pods/namespaces.
//! - Quarantine / Unquarantine: `PATCH /v1/workload/{podId}` with
//!   `{ "config": { "quarantine": true | false } }`.

use super::encode_uri_component;
use crate::neuvector::client::{Controller, SignIn};
use crate::neuvector::read_controller;
use crate::redaction::{redact_text, scrub};
use crate::response_http::{failure, REQUEST_TIMEOUT};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::{ConnectorError, ConnectorSettings};
use http::Method;
use ou_http_kit::TlsOptions;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

/// One child container inside a NeuVector pod workload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeuVectorChildWorkload {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub state: String,
}

/// One NeuVector pod/container workload record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeuVectorWorkload {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub pod_name: String,
    pub domain: String,
    pub host_name: String,
    pub state: String,
    pub cap_quarantine: bool,
    pub share_ns_with: String,
    pub quarantine_reason: String,
    pub children: Vec<NeuVectorChildWorkload>,
}

/// Result of resolving a target name/ID against NeuVector workloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NeuVectorWorkloadLookupResult {
    Found(NeuVectorWorkload),
    NotFound,
    Exited(NeuVectorWorkload),
    Ambiguous {
        match_count: usize,
        namespaces: Vec<String>,
    },
}

/// Outcome of a NeuVector quarantine/unquarantine call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeuVectorContainmentOutcome {
    Done,
    AlreadyDone,
}

fn is_container_id(s: &str) -> bool {
    (12..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_target_spec(raw: &str) -> (String, String, bool) {
    let trimmed = raw.trim();
    if let Some(slash) = trimmed.find('/') {
        if slash > 0 && slash < trimmed.len() - 1 {
            return (
                trimmed[..slash].trim().to_owned(),
                trimmed[slash + 1..].trim().to_owned(),
                false,
            );
        }
    }
    (String::new(), trimmed.to_owned(), is_container_id(trimmed))
}

fn read_str(obj: &serde_json::Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

fn parse_workload(value: &Value) -> Option<NeuVectorWorkload> {
    let obj = value.as_object()?;
    let id = read_str(obj, "id");
    if id.is_empty() {
        return None;
    }
    let mut children = Vec::new();
    if let Some(arr) = obj.get("children").and_then(Value::as_array) {
        for child in arr {
            let Some(cobj) = child.as_object() else {
                continue;
            };
            let cid = read_str(cobj, "id");
            if cid.is_empty() {
                continue;
            }
            children.push(NeuVectorChildWorkload {
                id: cid,
                name: read_str(cobj, "name"),
                display_name: read_str(cobj, "display_name"),
                state: read_str(cobj, "state").to_ascii_lowercase(),
            });
        }
    }
    Some(NeuVectorWorkload {
        id,
        name: read_str(obj, "name"),
        display_name: read_str(obj, "display_name"),
        pod_name: read_str(obj, "pod_name"),
        domain: read_str(obj, "domain"),
        host_name: read_str(obj, "host_name"),
        state: read_str(obj, "state").to_ascii_lowercase(),
        cap_quarantine: obj.get("cap_quarantine") != Some(&Value::Bool(false)),
        share_ns_with: read_str(obj, "share_ns_with"),
        quarantine_reason: read_str(obj, "quarantine_reason"),
        children,
    })
}

fn workload_matches_name(workload: &NeuVectorWorkload, wanted_lower: &str) -> bool {
    if workload.id.eq_ignore_ascii_case(wanted_lower)
        || workload.pod_name.eq_ignore_ascii_case(wanted_lower)
        || workload.display_name.eq_ignore_ascii_case(wanted_lower)
        || workload.name.eq_ignore_ascii_case(wanted_lower)
    {
        return true;
    }
    workload.children.iter().any(|child| {
        child.id.eq_ignore_ascii_case(wanted_lower)
            || child.display_name.eq_ignore_ascii_case(wanted_lower)
            || child.name.eq_ignore_ascii_case(wanted_lower)
    })
}

/// NeuVector Controller REST client for workload lookup and quarantine/unquarantine.
pub struct NeuVectorResponseClient {
    controller: Controller,
    transport: Arc<dyn ConnectorTransport>,
    session_token: Mutex<Option<String>>,
}

impl fmt::Debug for NeuVectorResponseClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NeuVectorResponseClient")
            .field("url", &self.controller.url)
            .finish_non_exhaustive()
    }
}

impl NeuVectorResponseClient {
    /// Builds a client from a NeuVector connection's settings (`readControllerSettings`).
    ///
    /// # Errors
    ///
    /// When the connection has no Controller URL configured or invalid credentials/TLS settings.
    pub fn from_settings(
        settings: &ConnectorSettings,
        transport: Arc<dyn ConnectorTransport>,
        missing_controller_message: &str,
    ) -> Result<Self, ConnectorError> {
        let Some(controller) = read_controller(settings)? else {
            return Err(ConnectorError::new(missing_controller_message));
        };
        Ok(Self {
            controller,
            transport,
            session_token: Mutex::new(None),
        })
    }

    fn secrets(&self) -> Vec<String> {
        let session = self.session_token.lock().clone().unwrap_or_default();
        match &self.controller.sign_in {
            SignIn::ApiKey(key) => {
                let secret = key.split_once(':').map_or("", |(_, s)| s);
                vec![key.clone(), secret.to_owned(), session]
            }
            SignIn::User { password, .. } => vec![password.clone(), session],
        }
    }

    fn auth_hint(&self, status: u16, is_write: bool) -> Option<&'static str> {
        match status {
            401 => Some(
                "Check the NeuVector API key or username and password on this connection.",
            ),
            403 if is_write => Some(
                "The NeuVector API key or user needs an admin or fedAdmin role to quarantine containers.",
            ),
            403 => Some(
                "The NeuVector API key or user needs permission to read workloads.",
            ),
            _ => None,
        }
    }

    async fn send_raw(
        &self,
        step: &str,
        method: Method,
        path: &str,
        auth_header: Option<(&str, String)>,
        body: Option<String>,
    ) -> Result<HttpResponse, ConnectorError> {
        let tls = TlsOptions {
            ca_pems: self.controller.ca.clone().map(|ca| vec![ca]),
            ..TlsOptions::default()
        };
        let url = format!("{}{path}", self.controller.url);
        let mut req = HttpRequest::new(method, url, REQUEST_TIMEOUT)
            .header("Accept", "application/json")
            .with_tls(tls);
        if let Some((name, val)) = auth_header {
            req = req.header(name, val);
        }
        if let Some(payload) = body {
            req = req.json(payload);
        }
        self.transport.send(req).await.map_err(|failed| {
            let code = failed.code().unwrap_or_default();
            ConnectorError::new(match code {
                "DEPTH_ZERO_SELF_SIGNED_CERT"
                | "UNABLE_TO_VERIFY_LEAF_SIGNATURE"
                | "SELF_SIGNED_CERT_IN_CHAIN"
                | "UNABLE_TO_GET_ISSUER_CERT_LOCALLY" => format!(
                    "{step} failed because the NeuVector controller's TLS certificate is not trusted. Paste your cluster or private CA certificate under CA certificate."
                ),
                "CERT_HAS_EXPIRED" | "CERT_NOT_YET_VALID" => format!(
                    "{step} failed because the NeuVector controller's TLS certificate is expired or not yet valid."
                ),
                "ERR_TLS_CERT_ALTNAME_INVALID" => format!(
                    "{step} failed because the NeuVector controller's TLS certificate does not match the Controller URL hostname."
                ),
                _ => {
                    let secrets = self.secrets();
                    let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
                    let why = scrub(&redact_text(&failed.to_string()), &secret_refs);
                    format!("{step} could not be completed: {why}")
                }
            })
        })
    }

    async fn get_auth_header(&self) -> Result<(&'static str, String), ConnectorError> {
        let (username, password) = match &self.controller.sign_in {
            SignIn::ApiKey(key) => return Ok(("X-Auth-Apikey", key.clone())),
            SignIn::User { name, password } => (name.clone(), password.clone()),
        };
        if let Some(token) = self.session_token.lock().clone() {
            return Ok(("X-Auth-Token", token));
        }
        let step = "NeuVector authentication";
        let body =
            json!({ "password": { "username": username, "password": password } }).to_string();
        let resp = self
            .send_raw(step, Method::POST, "/v1/auth", None, Some(body))
            .await?;
        if !resp.is_success() {
            let secrets = self.secrets();
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            return Err(failure(
                step,
                &resp,
                &secret_refs,
                self.auth_hint(resp.status, false),
            ));
        }
        let token = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| {
                v.get("token")
                    .and_then(|t| t.get("token"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .filter(|t| !t.is_empty())
            .ok_or_else(|| ConnectorError::new(format!("{step} returned no session token.")))?;
        *self.session_token.lock() = Some(token.clone());
        Ok(("X-Auth-Token", token))
    }

    /// Closes any open username/password session (`DELETE /v1/auth`). Never fails.
    pub async fn close(&self) {
        let token = self.session_token.lock().take();
        if let Some(tok) = token {
            let _ = self
                .send_raw(
                    "NeuVector sign-out",
                    Method::DELETE,
                    "/v1/auth",
                    Some(("X-Auth-Token", tok)),
                    None,
                )
                .await;
        }
    }

    /// Lists brief pod workloads, optionally filtered to Kubernetes namespace `domain`.
    pub async fn list_workloads_brief(
        &self,
        domain: Option<&str>,
    ) -> Result<Vec<NeuVectorWorkload>, ConnectorError> {
        let step = "NeuVector workload list";
        let auth = self.get_auth_header().await?;
        let path = match domain.filter(|d| !d.is_empty()) {
            Some(ns) => format!(
                "/v1/workload?brief=true&view=pod&f_domain={}",
                encode_uri_component(ns)
            ),
            None => "/v1/workload?brief=true&view=pod".to_owned(),
        };
        let resp = self
            .send_raw(step, Method::GET, &path, Some(auth), None)
            .await?;
        if !resp.is_success() {
            let secrets = self.secrets();
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            return Err(failure(
                step,
                &resp,
                &secret_refs,
                self.auth_hint(resp.status, false),
            ));
        }
        let raw_list = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.get("workloads").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        Ok(raw_list.iter().filter_map(parse_workload).collect())
    }

    /// Reads one workload by container/pod ID; returns `Ok(None)` on 404.
    pub async fn get_workload_by_id(
        &self,
        id: &str,
    ) -> Result<Option<NeuVectorWorkload>, ConnectorError> {
        let step = "NeuVector workload lookup";
        let auth = self.get_auth_header().await?;
        let path = format!("/v1/workload/{}", encode_uri_component(id));
        let resp = self
            .send_raw(step, Method::GET, &path, Some(auth), None)
            .await?;
        if resp.status == 404 {
            return Ok(None);
        }
        if !resp.is_success() {
            let secrets = self.secrets();
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            return Err(failure(
                step,
                &resp,
                &secret_refs,
                self.auth_hint(resp.status, false),
            ));
        }
        let parsed = serde_json::from_str::<Value>(&resp.body_text).ok();
        let workload = parsed
            .as_ref()
            .and_then(|v| v.get("workload").or(Some(v)))
            .and_then(parse_workload);
        Ok(workload)
    }

    /// Resolves a container ID, `namespace/pod`, or bare container/pod name to its pod workload.
    pub async fn find_workload(
        &self,
        target: &str,
    ) -> Result<NeuVectorWorkloadLookupResult, ConnectorError> {
        let (namespace, name, is_cid) = parse_target_spec(target);
        if name.is_empty() {
            return Ok(NeuVectorWorkloadLookupResult::NotFound);
        }
        if is_cid {
            if let Some(direct) = self.get_workload_by_id(&name).await? {
                let pod = if !direct.share_ns_with.is_empty() {
                    self.get_workload_by_id(&direct.share_ns_with)
                        .await?
                        .unwrap_or(direct)
                } else {
                    direct
                };
                return Ok(if pod.state == "exit" {
                    NeuVectorWorkloadLookupResult::Exited(pod)
                } else {
                    NeuVectorWorkloadLookupResult::Found(pod)
                });
            }
        }
        let workloads = self
            .list_workloads_brief((!namespace.is_empty()).then_some(namespace.as_str()))
            .await?;
        let wanted_lower = name.to_ascii_lowercase();
        let matches: Vec<NeuVectorWorkload> = workloads
            .into_iter()
            .filter(|w| {
                if !namespace.is_empty() && !w.domain.eq_ignore_ascii_case(&namespace) {
                    return false;
                }
                workload_matches_name(w, &wanted_lower)
            })
            .collect();
        if matches.is_empty() {
            return Ok(NeuVectorWorkloadLookupResult::NotFound);
        }
        let active: Vec<NeuVectorWorkload> = matches
            .iter()
            .filter(|w| w.state != "exit")
            .cloned()
            .collect();
        if active.is_empty() {
            return Ok(NeuVectorWorkloadLookupResult::Exited(matches[0].clone()));
        }
        if active.len() > 1 {
            let mut seen = HashSet::new();
            let mut namespaces = Vec::new();
            for w in &active {
                if !w.domain.is_empty() && seen.insert(w.domain.clone()) {
                    namespaces.push(w.domain.clone());
                }
            }
            return Ok(NeuVectorWorkloadLookupResult::Ambiguous {
                match_count: active.len(),
                namespaces,
            });
        }
        Ok(NeuVectorWorkloadLookupResult::Found(active[0].clone()))
    }

    /// Quarantines `workload`; returns `AlreadyDone` if already quarantined.
    pub async fn quarantine_workload(
        &self,
        workload: &NeuVectorWorkload,
    ) -> Result<NeuVectorContainmentOutcome, ConnectorError> {
        if workload.state == "quarantined" {
            return Ok(NeuVectorContainmentOutcome::AlreadyDone);
        }
        if workload.state == "exit" {
            return Err(ConnectorError::new(
                "The container has already exited in NeuVector.",
            ));
        }
        if !workload.cap_quarantine {
            return Err(ConnectorError::new(
                "NeuVector cannot quarantine this workload (host-network pod or system container).",
            ));
        }
        let step = "NeuVector container quarantine";
        let auth = self.get_auth_header().await?;
        let path = format!("/v1/workload/{}", encode_uri_component(&workload.id));
        let body = json!({ "config": { "quarantine": true } }).to_string();
        let resp = self
            .send_raw(step, Method::PATCH, &path, Some(auth), Some(body))
            .await?;
        if !resp.is_success() {
            let secrets = self.secrets();
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            return Err(failure(
                step,
                &resp,
                &secret_refs,
                self.auth_hint(resp.status, true),
            ));
        }
        Ok(NeuVectorContainmentOutcome::Done)
    }

    /// Releases `workload` from quarantine; returns `AlreadyDone` if not quarantined.
    pub async fn unquarantine_workload(
        &self,
        workload: &NeuVectorWorkload,
    ) -> Result<NeuVectorContainmentOutcome, ConnectorError> {
        if workload.state != "quarantined" {
            return Ok(NeuVectorContainmentOutcome::AlreadyDone);
        }
        let step = "NeuVector container release";
        let auth = self.get_auth_header().await?;
        let path = format!("/v1/workload/{}", encode_uri_component(&workload.id));
        let body = json!({ "config": { "quarantine": false } }).to_string();
        let resp = self
            .send_raw(step, Method::PATCH, &path, Some(auth), Some(body))
            .await?;
        if !resp.is_success() {
            let secrets = self.secrets();
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            return Err(failure(
                step,
                &resp,
                &secret_refs,
                self.auth_hint(resp.status, true),
            ));
        }
        Ok(NeuVectorContainmentOutcome::Done)
    }
}
