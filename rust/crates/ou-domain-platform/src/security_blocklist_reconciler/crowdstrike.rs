//! CrowdStrike Falcon IOC client & blocklist destination
//! (`CrowdStrikeFalconResponseClient.ts`, `CrowdStrikeBlockDestination.ts`,
//! `EndpointBlockDestinationSources.ts`).

use super::defender::decrypt_secrets_json;
use super::types::{
    provider_name, BlockEntry, DestinationAdapter, DestinationCapacity, DestinationError, EndMove,
    HeldItem, SupportVerdict, WriteResult,
};
use super::unusable::UnusableDestination;
use crate::security_data_hooks::security_block_rules::{value_key, Action, IndicatorType};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, TimeZone, Utc};
use http::Method;
use ou_security_connectors::containment::crowdstrike::{
    base_url_for_cloud as falcon_base_url_for_cloud, falcon_quoted_value as falcon_quoted,
};
use ou_security_connectors::response_http::{
    failure, falcon_retry_after_wait, request_oauth_token, send_bearer_json,
};
use ou_security_connectors::transport::{ConnectorTransport, HttpResponse};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

/// Source tag on Falcon IOCs created by OneUptime (`CROWDSTRIKE_IOC_SOURCE`).
pub const CROWDSTRIKE_IOC_SOURCE: &str = "OneUptime";

/// Audit comment on Falcon IOC mutations (`CROWDSTRIKE_IOC_COMMENT`).
pub const CROWDSTRIKE_IOC_COMMENT: &str = "OneUptime blocklist";

/// Batch size for Falcon IOC create / patch (`CROWDSTRIKE_IOC_BATCH_SIZE`).
pub const CROWDSTRIKE_IOC_BATCH_SIZE: usize = 200;

/// Page size for Falcon IOC listing (`CROWDSTRIKE_IOC_PAGE_SIZE`).
pub const CROWDSTRIKE_IOC_PAGE_SIZE: usize = 500;

/// Upper bound on pages read while listing OneUptime's Falcon IOCs.
const MAX_IOC_PAGES: usize = 200;

/// Batch size for Falcon IOC delete query string (`CROWDSTRIKE_IOC_DELETE_BATCH_SIZE`).
pub const CROWDSTRIKE_IOC_DELETE_BATCH_SIZE: usize = 100;

const CROWDSTRIKE_IOC_DESCRIPTION_MAX_LENGTH: usize = 500;
const CROWDSTRIKE_IOC_SCOPE_HINT: &str =
    "The connection's API client needs the IOC Management: Read and Write scopes.";

fn falcon_base_url(cloud: &str) -> Result<String, String> {
    let normalized = if cloud.is_empty() { "us-1" } else { cloud };
    falcon_base_url_for_cloud(normalized).ok_or_else(|| {
        format!("The connection's Falcon cloud \"{cloud}\" is not one OneUptime knows.")
    })
}

fn falcon_ioc_type(kind: IndicatorType) -> Option<&'static str> {
    match kind {
        IndicatorType::FileSha256 => Some("sha256"),
        IndicatorType::FileMd5 => Some("md5"),
        _ => None,
    }
}

fn read_falcon_time(val: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = val.and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let parsed = DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&Utc);
    if parsed.year() < 1971 {
        None
    } else {
        Some(parsed)
    }
}

#[derive(Debug, Clone)]
struct CrowdStrikeIoc {
    id: String,
    value: String,
    action: String,
    description: String,
    expiration: Option<DateTime<Utc>>,
    is_expired: bool,
}

#[derive(Debug, Clone)]
struct IocSubmission {
    ioc_type: &'static str,
    value: String,
    description: String,
    expiration: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct IocUpdate {
    id: String,
    description: String,
    expiration: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct IocWriteResult {
    id: Option<String>,
    is_done: bool,
    error: Option<String>,
}

/// Client for CrowdStrike Falcon's IOC Management API.
pub struct CrowdStrikeIocClient {
    base_url: String,
    client_id: String,
    client_secret: String,
    transport: Arc<dyn ConnectorTransport>,
    access_token: Mutex<Option<String>>,
}

/// Extracts stated plain-text refusal words from a CrowdStrike batch 400 body (`errors[].message`
/// or plain non-markup text), omitting raw HTML or unstructured JSON.
pub(super) fn crowdstrike_batch_error_words(status: u16, body_text: &str) -> String {
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(body_text) {
        if let Some(arr) = map.get("errors").and_then(Value::as_array) {
            let messages: Vec<String> = arr
                .iter()
                .filter_map(|item| item.get("message").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect();
            if !messages.is_empty() {
                return messages.join("; ").chars().take(500).collect();
            }
        }
        return format!("CrowdStrike Falcon returned HTTP {status}.");
    }
    let trimmed = body_text.trim();
    if trimmed.is_empty() || trimmed.starts_with(['<', '{', '[']) {
        return format!("CrowdStrike Falcon returned HTTP {status}.");
    }
    trimmed
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(500)
        .collect()
}

impl std::fmt::Debug for CrowdStrikeIocClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CrowdStrikeIocClient")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl CrowdStrikeIocClient {
    /// Creates a new Falcon IOC client bound strictly to the official CrowdStrike cloud host.
    pub fn new(
        cloud: &str,
        client_id: String,
        client_secret: String,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, String> {
        let base_url = falcon_base_url(cloud)?;
        Ok(Self {
            base_url,
            client_id,
            client_secret,
            transport,
            access_token: Mutex::new(None),
        })
    }

    async fn access_token(&self) -> Result<String, DestinationError> {
        if let Some(tok) = self.access_token.lock().await.clone() {
            return Ok(tok);
        }
        let secrets = [self.client_secret.as_str()];
        let token = request_oauth_token(
            self.transport.as_ref(),
            format!("{}/oauth2/token", self.base_url),
            &[
                ("client_id", self.client_id.as_str()),
                ("client_secret", self.client_secret.as_str()),
            ],
            "CrowdStrike Falcon token request",
            &secrets,
        )
        .await
        .map_err(|e| DestinationError::plain(e.message()))?;
        *self.access_token.lock().await = Some(token.clone());
        Ok(token)
    }

    async fn send_authenticated(
        &self,
        step: &str,
        method: Method,
        url: String,
        body: Option<String>,
    ) -> Result<(HttpResponse, String), DestinationError> {
        let token = self.access_token().await?;
        let secrets = [self.client_secret.as_str(), token.as_str()];
        let response = send_bearer_json(
            self.transport.as_ref(),
            step,
            method,
            url,
            &token,
            body,
            &secrets,
        )
        .await
        .map_err(|e| DestinationError::plain(e.message()))?;
        Ok((response, token))
    }

    fn ioc_failure(&self, step: &str, response: &HttpResponse, token: &str) -> DestinationError {
        if response.status == 429 {
            let wait = falcon_retry_after_wait(response, Utc::now())
                .map(|w| format!(", which asked OneUptime to wait {w}"))
                .unwrap_or_default();
            return DestinationError::plain(format!(
                "{step} was throttled by CrowdStrike Falcon{wait}. OneUptime tries again later."
            ));
        }
        let hint = matches!(response.status, 401 | 403).then_some(CROWDSTRIKE_IOC_SCOPE_HINT);
        let secrets = [self.client_secret.as_str(), token];
        DestinationError::plain(failure(step, response, &secrets, hint).message())
    }

    async fn list_iocs(&self) -> Result<Vec<CrowdStrikeIoc>, DestinationError> {
        let step = "CrowdStrike Falcon IOC list";
        let mut iocs = Vec::new();
        let mut after = String::new();
        let mut pages = 0usize;
        let mut seen_cursors: HashSet<String> = HashSet::new();
        loop {
            pages += 1;
            let url = {
                let mut params = url::form_urlencoded::Serializer::new(String::new());
                params
                    .append_pair(
                        "filter",
                        &format!("source:{}", falcon_quoted(CROWDSTRIKE_IOC_SOURCE)),
                    )
                    .append_pair("limit", &CROWDSTRIKE_IOC_PAGE_SIZE.to_string());
                if !after.is_empty() {
                    params.append_pair("after", &after);
                }
                format!(
                    "{}/iocs/combined/indicator/v1?{}",
                    self.base_url,
                    params.finish()
                )
            };
            let (response, token) = self
                .send_authenticated(step, Method::GET, url, None)
                .await?;
            if !response.is_success() {
                return Err(self.ioc_failure(step, &response, &token));
            }
            let body: Value = serde_json::from_str(&response.body_text).unwrap_or(Value::Null);
            let page = body
                .get("resources")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let page_len = page.len();
            for resource in page {
                let Some(obj) = resource.as_object() else {
                    continue;
                };
                let id = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if id.is_empty() || obj.get("deleted") == Some(&Value::Bool(true)) {
                    continue;
                }
                iocs.push(CrowdStrikeIoc {
                    id,
                    value: obj
                        .get("value")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    action: obj
                        .get("action")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    description: obj
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    expiration: read_falcon_time(obj.get("expiration")),
                    is_expired: obj.get("expired") == Some(&Value::Bool(true)),
                });
            }
            let next = body
                .get("meta")
                .and_then(|m| m.get("pagination"))
                .and_then(|p| p.get("after"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if page_len < CROWDSTRIKE_IOC_PAGE_SIZE
                || next.is_empty()
                || pages >= MAX_IOC_PAGES
                || !seen_cursors.insert(next.clone())
            {
                return Ok(iocs);
            }
            after = next;
        }
    }

    async fn create_iocs(
        &self,
        submissions: &[IocSubmission],
        comment: &str,
    ) -> Result<Vec<IocWriteResult>, DestinationError> {
        let step = "CrowdStrike Falcon IOC create";
        let mut results = Vec::with_capacity(submissions.len());
        for batch in submissions.chunks(CROWDSTRIKE_IOC_BATCH_SIZE) {
            let indicators: Vec<Value> = batch
                .iter()
                .map(|sub| {
                    let mut obj = json!({
                        "type": sub.ioc_type,
                        "value": sub.value,
                        "action": "prevent",
                        "severity": "high",
                        "platforms": ["windows", "mac", "linux"],
                        "applied_globally": true,
                        "source": CROWDSTRIKE_IOC_SOURCE,
                        "description": sub.description.chars().take(CROWDSTRIKE_IOC_DESCRIPTION_MAX_LENGTH).collect::<String>(),
                    });
                    if let Some(exp) = sub.expiration {
                        if let Some(map) = obj.as_object_mut() {
                            map.insert(
                                "expiration".to_string(),
                                json!(exp.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
                            );
                        }
                    }
                    obj
                })
                .collect();
            let url = format!("{}/iocs/entities/indicators/v1", self.base_url);
            let (response, token) = self
                .send_authenticated(
                    step,
                    Method::POST,
                    url,
                    Some(json!({ "comment": comment, "indicators": indicators }).to_string()),
                )
                .await?;
            if response.status != 400 && !response.is_success() {
                return Err(self.ioc_failure(step, &response, &token));
            }
            let body: Value = serde_json::from_str(&response.body_text).unwrap_or(Value::Null);
            let mut refused: HashMap<String, String> = HashMap::new();
            let mut created: HashMap<String, String> = HashMap::new();
            if let Some(resources) = body.get("resources").and_then(Value::as_array) {
                for r in resources {
                    let Some(obj) = r.as_object() else {
                        continue;
                    };
                    let val = obj
                        .get("value")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_lowercase();
                    let msg_type = obj
                        .get("message_type")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if matches!(msg_type, "error" | "warning") {
                        let msg = obj
                            .get("message")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("CrowdStrike Falcon refused it")
                            .to_string();
                        refused.insert(val, msg);
                    } else if let Some(id) = obj
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        created.insert(val, id.to_string());
                    }
                }
            }
            let batch_error = if response.status == 400 && refused.is_empty() {
                Some(crowdstrike_batch_error_words(
                    response.status,
                    &response.body_text,
                ))
            } else {
                None
            };
            for sub in batch {
                let val_lower = sub.value.to_lowercase();
                let err = refused
                    .get(&val_lower)
                    .cloned()
                    .or_else(|| batch_error.clone());
                results.push(IocWriteResult {
                    id: created.get(&val_lower).cloned(),
                    is_done: err.is_none(),
                    error: err,
                });
            }
        }
        Ok(results)
    }

    async fn update_iocs(
        &self,
        updates: &[IocUpdate],
        comment: &str,
    ) -> Result<(), DestinationError> {
        let step = "CrowdStrike Falcon IOC update";
        for batch in updates.chunks(CROWDSTRIKE_IOC_BATCH_SIZE) {
            let indicators: Vec<Value> = batch
                .iter()
                .map(|upd| {
                    let mut obj = json!({
                        "id": upd.id,
                        "action": "prevent",
                        "severity": "high",
                        "description": upd.description.chars().take(CROWDSTRIKE_IOC_DESCRIPTION_MAX_LENGTH).collect::<String>(),
                    });
                    if let Some(exp) = upd.expiration {
                        if let Some(map) = obj.as_object_mut() {
                            map.insert(
                                "expiration".to_string(),
                                json!(exp.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
                            );
                        }
                    }
                    obj
                })
                .collect();
            let url = format!("{}/iocs/entities/indicators/v1", self.base_url);
            let (response, token) = self
                .send_authenticated(
                    step,
                    Method::PATCH,
                    url,
                    Some(json!({ "comment": comment, "indicators": indicators }).to_string()),
                )
                .await?;
            if !response.is_success() {
                return Err(self.ioc_failure(step, &response, &token));
            }
        }
        Ok(())
    }

    async fn delete_iocs(&self, ids: &[String], comment: &str) -> Result<(), DestinationError> {
        let step = "CrowdStrike Falcon IOC delete";
        for batch in ids.chunks(CROWDSTRIKE_IOC_DELETE_BATCH_SIZE) {
            let url = {
                let mut params = url::form_urlencoded::Serializer::new(String::new());
                for id in batch {
                    params.append_pair("ids", id);
                }
                params.append_pair("comment", comment);
                format!(
                    "{}/iocs/entities/indicators/v1?{}",
                    self.base_url,
                    params.finish()
                )
            };
            let (response, token) = self
                .send_authenticated(step, Method::DELETE, url, None)
                .await?;
            if !response.is_success() && response.status != 404 {
                return Err(self.ioc_failure(step, &response, &token));
            }
        }
        Ok(())
    }
}

/// Reconciler destination for CrowdStrike Falcon (`CrowdStrikeBlockDestination`).
pub struct CrowdStrikeDestination {
    key: String,
    name: String,
    connection_id: Uuid,
    marker: String,
    client: CrowdStrikeIocClient,
}

impl std::fmt::Debug for CrowdStrikeDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CrowdStrikeDestination")
            .field("key", &self.key)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl CrowdStrikeDestination {
    /// Creates a new CrowdStrike Falcon destination.
    pub fn new(connection_id: Uuid, name: String, client: CrowdStrikeIocClient) -> Self {
        Self {
            key: format!("CrowdStrike:{connection_id}"),
            name,
            connection_id,
            marker: format!("[oneuptime:{connection_id}:"),
            client,
        }
    }

    fn describe(&self, entry: &BlockEntry) -> String {
        format!(
            "{} {}{}]",
            entry.comment,
            self.marker,
            entry.action.as_str()
        )
    }

    fn read_action(&self, ioc: &CrowdStrikeIoc) -> Option<Action> {
        let start = ioc.description.find(&self.marker)?;
        let rest = &ioc.description[start + self.marker.len()..];
        let action_str = rest.find(']').map(|end| &rest[..end]).unwrap_or("");
        Some(Action::from_name(action_str).unwrap_or(Action::Block))
    }
}

#[async_trait]
impl DestinationAdapter for CrowdStrikeDestination {
    fn key(&self) -> &str {
        &self.key
    }

    fn provider(&self) -> &'static str {
        provider_name::CROWDSTRIKE
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn connection_id(&self) -> Option<Uuid> {
        Some(self.connection_id)
    }

    fn enforces_on_every_machine(&self) -> bool {
        true
    }

    fn supports_move_ends(&self) -> bool {
        true
    }

    fn supports(
        &self,
        indicator_type: IndicatorType,
        action: Action,
        _value: &str,
    ) -> SupportVerdict {
        if falcon_ioc_type(indicator_type).is_some() {
            if action == Action::Challenge {
                return SupportVerdict::Unsupported {
                    reason: "CrowdStrike Falcon cannot challenge, only block".to_string(),
                    reason_sentence: None,
                };
            }
            return SupportVerdict::Supported;
        }
        let reason = match indicator_type {
            IndicatorType::FileSha1 => {
                "CrowdStrike Falcon blocks a file by its SHA-256 or MD5 hash, never its SHA-1"
            }
            IndicatorType::Url => "CrowdStrike Falcon has no URL indicators",
            _ => "CrowdStrike Falcon only detects a domain or an address on a computer, and never blocks it",
        };
        SupportVerdict::Unsupported {
            reason: reason.to_string(),
            reason_sentence: None,
        }
    }

    async fn capacity(&self) -> Result<DestinationCapacity, DestinationError> {
        Ok(DestinationCapacity {
            limit: None,
            full_reason: None,
            full_sentence: None,
        })
    }

    async fn read_back(&self) -> Result<Vec<HeldItem>, DestinationError> {
        let epoch_zero = Utc.timestamp_millis_opt(0).single();
        let mut held = Vec::new();
        for ioc in self.client.list_iocs().await? {
            let Some(action) = self.read_action(&ioc) else {
                continue;
            };
            let is_preventing = ioc.action == "prevent" && !ioc.is_expired;
            held.push(HeldItem {
                value: value_key(&ioc.value),
                action: action.as_str().to_string(),
                provider_ref: Some(ioc.id),
                confirmed_at: None,
                is_propagating: !is_preventing,
                expires_at: Some(if is_preventing {
                    ioc.expiration
                } else {
                    epoch_zero
                }),
                not_in_force_reason: None,
                not_in_force_sentence: None,
            });
        }
        Ok(held)
    }

    async fn apply(&self, entries: &[BlockEntry]) -> Result<Vec<WriteResult>, DestinationError> {
        let submissions: Vec<IocSubmission> = entries
            .iter()
            .map(|e| IocSubmission {
                ioc_type: falcon_ioc_type(e.indicator_type).unwrap_or("sha256"),
                value: e.value.clone(),
                description: self.describe(e),
                expiration: e.expires_at,
            })
            .collect();
        let results = self
            .client
            .create_iocs(&submissions, CROWDSTRIKE_IOC_COMMENT)
            .await?;
        Ok(entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| {
                let res = results.get(idx);
                let is_done = res.is_some_and(|r| r.is_done);
                let error = res.filter(|r| !r.is_done).map(|r| {
                    format!(
                        "CrowdStrike Falcon refused it: {}",
                        r.error.as_deref().unwrap_or("no reason given")
                    )
                });
                WriteResult {
                    value: entry.value.clone(),
                    action: entry.action.as_str().to_string(),
                    is_done,
                    provider_ref: res.and_then(|r| r.id.clone()),
                    error,
                    error_sentence: None,
                }
            })
            .collect())
    }

    async fn remove(&self, items: &[HeldItem]) -> Result<Vec<WriteResult>, DestinationError> {
        let ids: Vec<String> = items
            .iter()
            .filter_map(|i| i.provider_ref.clone())
            .filter(|s| !s.is_empty())
            .collect();
        self.client
            .delete_iocs(&ids, CROWDSTRIKE_IOC_COMMENT)
            .await?;
        Ok(items
            .iter()
            .map(|item| {
                let has_ref = item.provider_ref.as_deref().is_some_and(|s| !s.is_empty());
                WriteResult {
                    value: item.value.clone(),
                    action: item.action.clone(),
                    is_done: has_ref,
                    provider_ref: None,
                    error: (!has_ref).then(|| {
                        "OneUptime does not know which CrowdStrike Falcon IOC holds it".to_string()
                    }),
                    error_sentence: None,
                }
            })
            .collect())
    }

    async fn move_ends(&self, moves: &[EndMove]) -> Result<Vec<WriteResult>, DestinationError> {
        let updates: Vec<IocUpdate> = moves
            .iter()
            .filter_map(|m| {
                let id = m.item.provider_ref.as_deref().filter(|s| !s.is_empty())?;
                Some(IocUpdate {
                    id: id.to_string(),
                    description: self.describe(&m.entry),
                    expiration: m.entry.expires_at,
                })
            })
            .collect();
        self.client
            .update_iocs(&updates, CROWDSTRIKE_IOC_COMMENT)
            .await?;
        Ok(moves
            .iter()
            .map(|m| {
                let has_ref = m
                    .item
                    .provider_ref
                    .as_deref()
                    .is_some_and(|s| !s.is_empty());
                WriteResult {
                    value: m.entry.value.clone(),
                    action: m.entry.action.as_str().to_string(),
                    is_done: has_ref,
                    provider_ref: None,
                    error: (!has_ref).then(|| {
                        "OneUptime does not know which CrowdStrike Falcon IOC holds it".to_string()
                    }),
                    error_sentence: None,
                }
            })
            .collect())
    }
}

/// Lists all CrowdStrike Falcon destinations with `config.blockIndicators == true` for `project_id`.
pub async fn find_crowdstrike_destinations(
    pool: &PgPool,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    transport: &Arc<dyn ConnectorTransport>,
) -> Result<Vec<Box<dyn DestinationAdapter>>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "config", "secrets"
           FROM "SecurityEventConnection"
           WHERE "projectId" = $1 AND "provider" = 'crowdstrike-falcon'
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 10000"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load CrowdStrike connections: {e}"))?;

    let enabled: Vec<_> = rows
        .into_iter()
        .filter(|r| {
            r.try_get::<Option<Value>, _>("config")
                .ok()
                .flatten()
                .and_then(|c| c.get("blockIndicators").and_then(Value::as_bool))
                == Some(true)
        })
        .collect();

    let count = enabled.len();
    let mut out: Vec<Box<dyn DestinationAdapter>> = Vec::with_capacity(count);
    for row in enabled {
        let conn_id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let conn_name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default()
            .trim()
            .to_string();
        let config: Value = row
            .try_get::<Option<Value>, _>("config")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let secrets = decrypt_secrets_json(
            row.try_get::<Option<String>, _>("secrets")
                .ok()
                .flatten()
                .as_deref(),
            encryption_secret,
            previous_encryption_secret,
        );
        let cfg_str = |k: &str| {
            config
                .get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        };
        let sec_str = |k: &str| {
            secrets
                .get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        };
        let cloud = {
            let c = cfg_str("cloud");
            if c.is_empty() {
                "us-1".to_string()
            } else {
                c
            }
        };
        let display = if count > 1 && !conn_name.is_empty() {
            format!("CrowdStrike Falcon ({conn_name})")
        } else {
            "CrowdStrike Falcon".to_string()
        };
        let client = CrowdStrikeIocClient::new(
            &cloud,
            cfg_str("clientId"),
            sec_str("clientSecret"),
            Arc::clone(transport),
        );
        out.push(match client {
            Ok(client) => Box::new(CrowdStrikeDestination::new(conn_id, display, client)),
            Err(why) => Box::new(UnusableDestination::new(
                provider_name::CROWDSTRIKE,
                conn_id,
                display,
                why,
            )),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security_connectors::transport::{HttpRequest, TransportError};
    use std::collections::BTreeMap;

    #[derive(Debug)]
    struct UnusedTransport;

    #[async_trait]
    impl ConnectorTransport for UnusedTransport {
        async fn send(&self, _request: HttpRequest) -> Result<HttpResponse, TransportError> {
            Err(TransportError::new("unused"))
        }
    }

    #[test]
    fn ioc_failure_formats_rate_limit_scope_hint_and_redacts_secrets() {
        let client = CrowdStrikeIocClient::new(
            "us-1",
            "cid-1".to_string(),
            "super-secret-cs".to_string(),
            Arc::new(UnusedTransport),
        );
        assert!(client.is_ok(), "{client:?}");
        let Ok(client) = client else {
            return;
        };

        let mut headers = BTreeMap::new();
        headers.insert(
            "x-ratelimit-retryafter".to_string(),
            (Utc::now().timestamp() + 30).to_string(),
        );
        let throttled = client.ioc_failure(
            "CrowdStrike Falcon IOC list",
            &HttpResponse::new(429, "too many", headers),
            "tok-cs",
        );
        assert!(throttled
            .message
            .contains("throttled by CrowdStrike Falcon"));
        assert!(throttled.message.contains("wait"));

        let denied = client.ioc_failure(
            "CrowdStrike Falcon IOC write",
            &HttpResponse::new(403, "denied super-secret-cs tok-cs", BTreeMap::new()),
            "tok-cs",
        );
        assert!(denied.message.contains("IOC Management"));
        assert!(!denied.message.contains("super-secret-cs"));
        assert!(!denied.message.contains("tok-cs"));
    }
}
