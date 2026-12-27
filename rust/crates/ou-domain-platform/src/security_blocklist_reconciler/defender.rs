//! Microsoft Defender for Endpoint indicator client & blocklist destination
//! (`MicrosoftDefenderEndpointClient.ts`, `MicrosoftDefenderBlockDestination.ts`,
//! `EndpointBlockDestinationSources.ts`).

use super::types::{
    format_en_us_number, provider_name, BlockEntry, DestinationAdapter, DestinationCapacity,
    DestinationError, EndMove, HeldItem, SupportVerdict, WriteResult,
};
use super::unusable::UnusableDestination;
use crate::security_data_hooks::network_address_block::AddressFamily;
use crate::security_data_hooks::security_block_rules::{
    read_value, value_key, Action, IndicatorType,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use http::Method;
use ou_crypto::decrypt_with_rotation;
use ou_http_kit::parse_retry_after;
use ou_security_connectors::containment::defender::{
    defender_cloud_endpoints, DefenderCloudEndpoints,
};
use ou_security_connectors::containment::odata_quoted_value as odata_quoted;
use ou_security_connectors::response_http::{
    describe_wait, failure, request_oauth_token, send_bearer_json,
};
use ou_security_connectors::transport::{ConnectorTransport, HttpResponse};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use uuid::Uuid;

/// Application name written on Defender indicators created by OneUptime
/// (`DEFENDER_INDICATOR_APPLICATION`).
pub const DEFENDER_INDICATOR_APPLICATION: &str = "OneUptime";

/// Maximum active indicators a Defender tenant holds (`DEFENDER_MAX_ACTIVE_INDICATORS`).
pub const DEFENDER_MAX_ACTIVE_INDICATORS: usize = 15_000;

/// Maximum indicators per import or BatchDelete call (`DEFENDER_INDICATOR_BATCH_SIZE`).
pub const DEFENDER_INDICATOR_BATCH_SIZE: usize = 500;

/// Maximum indicators per OData list page (`DEFENDER_INDICATOR_PAGE_SIZE`).
pub const DEFENDER_INDICATOR_PAGE_SIZE: usize = 10_000;

/// Upper bound on indicator pages read while listing OneUptime's Defender indicators.
const MAX_INDICATOR_PAGES: usize = 100;

const DEFENDER_INDICATOR_TITLE_MAX_LENGTH: usize = 100;
const DEFENDER_INDICATOR_DESCRIPTION_MAX_LENGTH: usize = 500;

const DEFENDER_INDICATORS_PERMISSION_HINT: &str =
    "The app registration needs the WindowsDefenderATP application permission Ti.ReadWrite.All, with admin consent.";

/// Description marker identifying which OneUptime connection owns an indicator
/// (`getDefenderIndicatorMarker`).
pub fn defender_indicator_marker(connection_id: Uuid) -> String {
    format!("[oneuptime:{connection_id}]")
}

/// Formats an IP address as Defender expects it: IPv4 dotted, IPv6 expanded to all 8 groups
/// (`toDefenderAddress`).
pub fn to_defender_address(value: &str) -> String {
    let Some(read) = read_value(value) else {
        return value.to_string();
    };
    let Some(block) = read.block else {
        return value.to_string();
    };
    if block.family == AddressFamily::V4 {
        return read.value;
    }
    block
        .groups
        .iter()
        .map(|g| format!("{g:x}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn defender_indicator_type(kind: IndicatorType) -> Option<&'static str> {
    match kind {
        IndicatorType::IpAddress => Some("IpAddress"),
        IndicatorType::Domain => Some("DomainName"),
        IndicatorType::Url => Some("Url"),
        IndicatorType::FileSha256 => Some("FileSha256"),
        IndicatorType::FileSha1 => Some("FileSha1"),
        IndicatorType::FileMd5 => Some("FileMd5"),
        IndicatorType::IpRange | IndicatorType::Asn => None,
    }
}

fn to_defender_action(action: Action) -> &'static str {
    if action == Action::BlockAndQuarantine {
        "BlockAndRemediate"
    } else {
        "Block"
    }
}

fn from_defender_action(action: &str) -> String {
    match action {
        "BlockAndRemediate" => Action::BlockAndQuarantine.as_str().to_string(),
        "Block" => Action::Block.as_str().to_string(),
        other => other.to_string(),
    }
}

fn resolve_defender_endpoints(cloud: &str) -> Result<DefenderCloudEndpoints, String> {
    let normalized = if cloud.is_empty() { "public" } else { cloud };
    defender_cloud_endpoints(normalized).ok_or_else(|| {
        format!("The connection's Microsoft cloud \"{cloud}\" is not one OneUptime knows.")
    })
}

#[derive(Debug, Clone)]
struct DefenderIndicator {
    id: String,
    indicator_value: String,
    action: String,
    description: String,
    expiration_time: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct DefenderSubmission {
    indicator_value: String,
    indicator_type: &'static str,
    action: &'static str,
    title: String,
    description: String,
    expiration_time: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct DefenderImportResult {
    id: Option<String>,
    is_failed: bool,
    failure_reason: Option<String>,
}

/// Client for Microsoft Defender for Endpoint's `/api/indicators` API.
pub struct DefenderEndpointClient {
    endpoints: DefenderCloudEndpoints,
    tenant_id: String,
    client_id: String,
    client_secret: String,
    transport: Arc<dyn ConnectorTransport>,
    access_token: Mutex<Option<String>>,
}

impl std::fmt::Debug for DefenderEndpointClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DefenderEndpointClient")
            .field("api_host", &self.endpoints.api_host)
            .finish_non_exhaustive()
    }
}

impl DefenderEndpointClient {
    /// Creates a new Defender endpoint client bound strictly to the official Microsoft cloud hosts.
    pub fn new(
        tenant_id: String,
        client_id: String,
        client_secret: String,
        cloud: &str,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, String> {
        let endpoints = resolve_defender_endpoints(cloud)?;
        Ok(Self {
            endpoints,
            tenant_id,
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
        let tenant: String =
            url::form_urlencoded::byte_serialize(self.tenant_id.as_bytes()).collect();
        let scope = format!("{}/.default", self.endpoints.resource);
        let url = format!("{}/{tenant}/oauth2/v2.0/token", self.endpoints.login_host);
        let secrets = [self.client_secret.as_str()];
        let token = request_oauth_token(
            self.transport.as_ref(),
            url,
            &[
                ("grant_type", "client_credentials"),
                ("client_id", self.client_id.as_str()),
                ("client_secret", self.client_secret.as_str()),
                ("scope", scope.as_str()),
            ],
            "Microsoft Defender token request",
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

    fn indicator_failure(
        &self,
        step: &str,
        response: &HttpResponse,
        token: &str,
    ) -> DestinationError {
        if response.status == 429 {
            let wait = response
                .header("retry-after")
                .and_then(|after| parse_retry_after(after, Utc::now(), Duration::from_secs(3600)))
                .map(|w| {
                    format!(
                        ", and asked OneUptime to wait {}",
                        describe_wait(w.as_secs_f64())
                    )
                })
                .unwrap_or_default();
            return DestinationError::plain(format!(
                "{step} was throttled: Microsoft Defender takes 100 calls a minute and 1,500 an hour{wait}. OneUptime tries again later."
            ));
        }
        let body: Value = serde_json::from_str(&response.body_text).unwrap_or(Value::Null);
        let code = body
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(Value::as_str);
        let hint = if code == Some("DisabledFeature") {
            Some("Turn on Custom network indicators, and Allow or block file for files, in Microsoft Defender's Settings > Endpoints > Advanced features.")
        } else if matches!(response.status, 401 | 403) {
            Some(DEFENDER_INDICATORS_PERMISSION_HINT)
        } else {
            None
        };
        let secrets = [self.client_secret.as_str(), token];
        DestinationError::plain(failure(step, response, &secrets, hint).message())
    }

    async fn list_indicators(&self) -> Result<Vec<DefenderIndicator>, DestinationError> {
        let step = "Microsoft Defender indicator list";
        let mut indicators = Vec::new();
        let mut skip = 0usize;
        let mut pages = 0usize;
        loop {
            pages += 1;
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair(
                    "$filter",
                    &format!(
                        "application eq {}",
                        odata_quoted(DEFENDER_INDICATOR_APPLICATION)
                    ),
                )
                .append_pair("$top", &DEFENDER_INDICATOR_PAGE_SIZE.to_string())
                .append_pair("$skip", &skip.to_string())
                .finish();
            let url = format!("{}/api/indicators?{query}", self.endpoints.api_host);
            let (response, token) = self
                .send_authenticated(step, Method::GET, url, None)
                .await?;
            if !response.is_success() {
                return Err(self.indicator_failure(step, &response, &token));
            }
            let body: Value = serde_json::from_str(&response.body_text).unwrap_or(Value::Null);
            let page = body
                .get("value")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let page_len = page.len();
            for item in page {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let id = read_json_text(obj.get("id"));
                if id.is_empty() {
                    continue;
                }
                indicators.push(DefenderIndicator {
                    id,
                    indicator_value: read_json_text(obj.get("indicatorValue")),
                    action: read_json_text(obj.get("action")),
                    description: read_json_text(obj.get("description")),
                    expiration_time: obj
                        .get("expirationTime")
                        .and_then(Value::as_str)
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.with_timezone(&Utc)),
                });
            }
            if page_len < DEFENDER_INDICATOR_PAGE_SIZE || pages >= MAX_INDICATOR_PAGES {
                return Ok(indicators);
            }
            skip += DEFENDER_INDICATOR_PAGE_SIZE;
        }
    }

    async fn import_indicators(
        &self,
        submissions: &[DefenderSubmission],
    ) -> Result<Vec<DefenderImportResult>, DestinationError> {
        let step = "Microsoft Defender indicator import";
        let mut results = Vec::with_capacity(submissions.len());

        for batch in submissions.chunks(DEFENDER_INDICATOR_BATCH_SIZE) {
            let payload_items: Vec<Value> = batch
                .iter()
                .map(|sub| {
                    let mut obj = json!({
                        "indicatorValue": sub.indicator_value,
                        "indicatorType": sub.indicator_type,
                        "action": sub.action,
                        "application": DEFENDER_INDICATOR_APPLICATION,
                        "title": sub.title.chars().take(DEFENDER_INDICATOR_TITLE_MAX_LENGTH).collect::<String>(),
                        "description": sub.description.chars().take(DEFENDER_INDICATOR_DESCRIPTION_MAX_LENGTH).collect::<String>(),
                        "severity": "High",
                        "generateAlert": false,
                    });
                    if let Some(exp) = sub.expiration_time {
                        if let Some(map) = obj.as_object_mut() {
                            map.insert(
                                "expirationTime".to_string(),
                                json!(exp.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
                            );
                        }
                    }
                    obj
                })
                .collect();

            let url = format!("{}/api/indicators/import", self.endpoints.api_host);
            let (response, token) = self
                .send_authenticated(
                    step,
                    Method::POST,
                    url,
                    Some(json!({ "Indicators": payload_items }).to_string()),
                )
                .await?;
            if !response.is_success() {
                return Err(self.indicator_failure(step, &response, &token));
            }
            let body: Value = serde_json::from_str(&response.body_text).unwrap_or(Value::Null);
            let mut answered: HashMap<String, DefenderImportResult> = HashMap::new();
            if let Some(items) = body.get("value").and_then(Value::as_array) {
                for item in items {
                    let Some(obj) = item.as_object() else {
                        continue;
                    };
                    let indicator = read_json_text(obj.get("indicator"));
                    let id = read_json_text(obj.get("id"));
                    let failure_reason = read_json_text(obj.get("failureReason"));
                    answered.insert(
                        indicator.to_lowercase(),
                        DefenderImportResult {
                            id: (!id.is_empty()).then_some(id),
                            is_failed: obj.get("isFailed") == Some(&Value::Bool(true)),
                            failure_reason: (!failure_reason.is_empty()).then_some(failure_reason),
                        },
                    );
                }
            }

            for sub in batch {
                let res = answered
                    .get(&sub.indicator_value.to_lowercase())
                    .cloned()
                    .unwrap_or_else(|| DefenderImportResult {
                        id: None,
                        is_failed: true,
                        failure_reason: Some(
                            "Microsoft Defender said nothing about it".to_string(),
                        ),
                    });
                results.push(res);
            }
        }
        Ok(results)
    }

    async fn delete_indicators(
        &self,
        ids: &[String],
    ) -> Result<HashMap<String, String>, DestinationError> {
        let step = "Microsoft Defender indicator delete";
        let mut failures = HashMap::new();

        for batch in ids.chunks(DEFENDER_INDICATOR_BATCH_SIZE) {
            let url = format!("{}/api/indicators/BatchDelete", self.endpoints.api_host);
            let (response, token) = self
                .send_authenticated(
                    step,
                    Method::POST,
                    url,
                    Some(json!({ "IndicatorIds": batch }).to_string()),
                )
                .await?;
            if response.is_success() {
                continue;
            }
            if response.status != 404 {
                return Err(self.indicator_failure(step, &response, &token));
            }
            for id in batch {
                let encoded: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
                let one_url = format!("{}/api/indicators/{encoded}", self.endpoints.api_host);
                let (one, tok) = self
                    .send_authenticated(step, Method::DELETE, one_url, None)
                    .await?;
                if one.is_success() || one.status == 404 {
                    continue;
                }
                if matches!(one.status, 429 | 403) {
                    return Err(self.indicator_failure(step, &one, &tok));
                }
                failures.insert(id.clone(), self.indicator_failure(step, &one, &tok).message);
            }
        }
        Ok(failures)
    }
}

fn read_json_text(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Reconciler destination for Microsoft Defender for Endpoint (`MicrosoftDefenderBlockDestination`).
pub struct MicrosoftDefenderDestination {
    key: String,
    name: String,
    connection_id: Uuid,
    marker: String,
    client: DefenderEndpointClient,
    listed: Mutex<Option<Vec<DefenderIndicator>>>,
}

impl std::fmt::Debug for MicrosoftDefenderDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MicrosoftDefenderDestination")
            .field("key", &self.key)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl MicrosoftDefenderDestination {
    /// Creates a new Microsoft Defender destination.
    pub fn new(connection_id: Uuid, name: String, client: DefenderEndpointClient) -> Self {
        Self {
            key: format!("MicrosoftDefender:{connection_id}"),
            name,
            connection_id,
            marker: defender_indicator_marker(connection_id),
            client,
            listed: Mutex::new(None),
        }
    }

    fn to_submission(&self, entry: &BlockEntry) -> DefenderSubmission {
        let value = if entry.indicator_type == IndicatorType::IpAddress {
            to_defender_address(&entry.value)
        } else {
            entry.value.clone()
        };
        DefenderSubmission {
            indicator_value: value,
            indicator_type: defender_indicator_type(entry.indicator_type).unwrap_or("DomainName"),
            action: to_defender_action(entry.action),
            title: format!("OneUptime: {}", entry.value),
            description: format!("{} {}", entry.comment, self.marker),
            expiration_time: entry.expires_at,
        }
    }
}

#[async_trait]
impl DestinationAdapter for MicrosoftDefenderDestination {
    fn key(&self) -> &str {
        &self.key
    }

    fn provider(&self) -> &'static str {
        provider_name::MICROSOFT_DEFENDER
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
        if action == Action::Challenge {
            return SupportVerdict::Unsupported {
                reason: "Microsoft Defender cannot challenge, only block".to_string(),
                reason_sentence: None,
            };
        }
        if indicator_type == IndicatorType::IpRange {
            return SupportVerdict::Unsupported {
                reason: "Microsoft Defender blocks one address at a time, never a range"
                    .to_string(),
                reason_sentence: None,
            };
        }
        if defender_indicator_type(indicator_type).is_none() {
            return SupportVerdict::Unsupported {
                reason: "Microsoft Defender cannot block this".to_string(),
                reason_sentence: None,
            };
        }
        SupportVerdict::Supported
    }

    async fn capacity(&self) -> Result<DestinationCapacity, DestinationError> {
        let listed = self.client.list_indicators().await?;
        *self.listed.lock().await = Some(listed);
        Ok(DestinationCapacity {
            limit: Some(DEFENDER_MAX_ACTIVE_INDICATORS),
            full_reason: Some(format!(
                "Microsoft Defender holds {} indicators at most, the tenant's own included",
                format_en_us_number(DEFENDER_MAX_ACTIVE_INDICATORS)
            )),
            full_sentence: None,
        })
    }

    async fn read_back(&self) -> Result<Vec<HeldItem>, DestinationError> {
        let cached = self.listed.lock().await.take();
        let listed = match cached {
            Some(list) => list,
            None => self.client.list_indicators().await?,
        };
        let mut held = Vec::new();
        for ind in listed {
            if !ind.description.contains(&self.marker) {
                continue;
            }
            held.push(HeldItem {
                value: value_key(&ind.indicator_value),
                action: from_defender_action(&ind.action),
                provider_ref: Some(ind.id),
                confirmed_at: None,
                is_propagating: false,
                expires_at: Some(ind.expiration_time),
                not_in_force_reason: None,
                not_in_force_sentence: None,
            });
        }
        Ok(held)
    }

    async fn apply(&self, entries: &[BlockEntry]) -> Result<Vec<WriteResult>, DestinationError> {
        *self.listed.lock().await = None;
        let submissions: Vec<DefenderSubmission> =
            entries.iter().map(|e| self.to_submission(e)).collect();
        let results = self.client.import_indicators(&submissions).await?;
        Ok(entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| {
                let res = results.get(idx);
                let is_done = res.is_some_and(|r| !r.is_failed);
                let error = res.filter(|r| r.is_failed).map(|r| {
                    format!(
                        "Microsoft Defender refused it: {}",
                        r.failure_reason.as_deref().unwrap_or("no reason given")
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
        *self.listed.lock().await = None;
        let ids: Vec<String> = items
            .iter()
            .filter_map(|i| i.provider_ref.clone())
            .filter(|s| !s.is_empty())
            .collect();
        let failures = self.client.delete_indicators(&ids).await?;
        Ok(items
            .iter()
            .map(|item| {
                let error = match item.provider_ref.as_deref().filter(|s| !s.is_empty()) {
                    Some(id) => failures.get(id).cloned(),
                    None => Some(
                        "OneUptime does not know which Microsoft Defender indicator holds it"
                            .to_string(),
                    ),
                };
                WriteResult {
                    value: item.value.clone(),
                    action: item.action.clone(),
                    is_done: error.is_none(),
                    provider_ref: None,
                    error,
                    error_sentence: None,
                }
            })
            .collect())
    }

    async fn move_ends(&self, moves: &[EndMove]) -> Result<Vec<WriteResult>, DestinationError> {
        let items: Vec<HeldItem> = moves.iter().map(|m| m.item.clone()).collect();
        let entries: Vec<BlockEntry> = moves.iter().map(|m| m.entry.clone()).collect();
        let _ = self.remove(&items).await?;
        self.apply(&entries).await
    }
}

/// Lists all Microsoft Defender destinations with `config.blockIndicators == true` for `project_id`.
pub async fn find_defender_destinations(
    pool: &PgPool,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    transport: &Arc<dyn ConnectorTransport>,
) -> Result<Vec<Box<dyn DestinationAdapter>>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "config", "secrets"
           FROM "SecurityEventConnection"
           WHERE "projectId" = $1 AND "provider" = 'microsoft-defender-xdr'
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 10000"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load Defender connections: {e}"))?;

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
                "public".to_string()
            } else {
                c
            }
        };
        let display = if count > 1 && !conn_name.is_empty() {
            format!("Microsoft Defender ({conn_name})")
        } else {
            "Microsoft Defender".to_string()
        };
        let client = DefenderEndpointClient::new(
            cfg_str("tenantId"),
            cfg_str("clientId"),
            sec_str("clientSecret"),
            &cloud,
            Arc::clone(transport),
        );
        out.push(match client {
            Ok(client) => Box::new(MicrosoftDefenderDestination::new(conn_id, display, client)),
            Err(why) => Box::new(UnusableDestination::new(
                provider_name::MICROSOFT_DEFENDER,
                conn_id,
                display,
                why,
            )),
        });
    }
    Ok(out)
}

/// Decrypts a `SecurityEventConnection.secrets` column into a JSON object (empty object on
/// empty/unparseable input).
pub(crate) fn decrypt_secrets_json(
    raw: Option<&str>,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Value {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return json!({});
    };
    let decoded = decrypt_with_rotation(raw, encryption_secret, previous_encryption_secret)
        .unwrap_or_else(|_| raw.to_string());
    serde_json::from_str::<Value>(&decoded).unwrap_or_else(|_| json!({}))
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
    fn to_defender_address_expands_ipv6_to_eight_groups() {
        assert_eq!(to_defender_address("203.0.113.7"), "203.0.113.7");
        assert_eq!(to_defender_address("2001:db8::1"), "2001:db8:0:0:0:0:0:1");
    }

    #[test]
    fn indicator_failure_handles_429_disabled_feature_auth_hint_and_redacts_secrets() {
        let client = DefenderEndpointClient::new(
            "11111111-1111-4111-8111-111111111111".to_string(),
            "22222222-2222-4222-8222-222222222222".to_string(),
            "super-secret-def".to_string(),
            "public",
            Arc::new(UnusedTransport),
        );
        assert!(client.is_ok(), "{client:?}");
        let Ok(client) = client else {
            return;
        };

        let mut headers = BTreeMap::new();
        headers.insert("retry-after".to_string(), "45".to_string());
        let throttled = client.indicator_failure(
            "Microsoft Defender indicator list",
            &HttpResponse::new(429, "slow down", headers),
            "tok-def",
        );
        assert!(throttled.message.contains("100 calls a minute"));
        assert!(throttled.message.contains("wait"));

        let disabled = client.indicator_failure(
            "Microsoft Defender indicator write",
            &HttpResponse::new(
                400,
                json!({ "error": { "code": "DisabledFeature", "message": "feature off" } })
                    .to_string(),
                BTreeMap::new(),
            ),
            "tok-def",
        );
        assert!(disabled.message.contains("Custom network indicators"));

        let denied = client.indicator_failure(
            "Microsoft Defender indicator write",
            &HttpResponse::new(403, "forbidden super-secret-def tok-def", BTreeMap::new()),
            "tok-def",
        );
        assert!(denied.message.contains("Ti.ReadWrite.All"));
        assert!(!denied.message.contains("super-secret-def"));
        assert!(!denied.message.contains("tok-def"));
    }
}
