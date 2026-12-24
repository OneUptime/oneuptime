//! Keystone v3 authentication, catalog region & URL lookup, single-flight token session,
//! bounded backoff, and in-memory collector state (`OpenStackKeystone.ts`,
//! `OpenStackCatalog.ts`, `OpenStackBackoff.ts`, `OpenStackCollectorMemory.ts` at
//! `9d77202ce4e`).

use crate::openstack::transport::{
    read_error_message, OpenStackHttpRequest, OpenStackTransport, OpenStackTransportError,
};
use crate::openstack::types::{
    parse_openstack_utc_ms, OpenStackCollectionErrorCode, OpenStackCredential,
    OpenStackPresentedCertificate, OpenStackServiceType,
};
use chrono::DateTime;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;
use url::Url;

// =========================================================================
// Catalog lookup (`OpenStackCatalog.ts`)
// =========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackCatalogEndpoint {
    pub interface_name: String,
    pub region_name: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackCatalogService {
    pub service_type: String,
    pub name: String,
    pub endpoints: Vec<OpenStackCatalogEndpoint>,
}

/// Catalog service-type aliases per [`OpenStackServiceType`] (`OPENSTACK_CATALOG_TYPES`).
pub fn catalog_types_for(service: OpenStackServiceType) -> &'static [&'static str] {
    match service {
        OpenStackServiceType::Identity => &["identity"],
        OpenStackServiceType::Compute => &["compute", "compute_legacy"],
        OpenStackServiceType::Placement => &["placement"],
        OpenStackServiceType::Network => &["network"],
        OpenStackServiceType::Volume => &["block-storage", "volumev3", "volumev2", "volume"],
        OpenStackServiceType::Image => &["image"],
        OpenStackServiceType::Orchestration => &["orchestration"],
        OpenStackServiceType::ContainerInfra => &["container-infra"],
        OpenStackServiceType::Rating => &["rating"],
        OpenStackServiceType::BareMetal => &["baremetal"],
        OpenStackServiceType::SharedFileSystems => &["sharev2", "shared-file-system"],
        OpenStackServiceType::LoadBalancer => &["load-balancer"],
        OpenStackServiceType::Database => &["database"],
        OpenStackServiceType::KeyManager => &["key-manager"],
        OpenStackServiceType::ObjectStore => &["object-store"],
        OpenStackServiceType::Metric => &["metric"],
        OpenStackServiceType::Dns => &["dns"],
    }
}

/// Maps a Keystone catalog `type` back to [`OpenStackServiceType`] (`getOpenStackServiceOfCatalogType`).
pub fn service_of_catalog_type(catalog_type: &str) -> Option<OpenStackServiceType> {
    crate::openstack::types::SERVICES_IN_ORDER
        .into_iter()
        .find(|&svc| catalog_types_for(svc).contains(&catalog_type))
}

/// Returns all region names present in the catalog, sorted (`getOpenStackCatalogRegions`).
pub fn get_openstack_catalog_regions(catalog: &[OpenStackCatalogService]) -> Vec<String> {
    let mut regions: Vec<String> = Vec::new();
    for service in catalog {
        for ep in &service.endpoints {
            if !ep.region_name.is_empty() && !regions.contains(&ep.region_name) {
                regions.push(ep.region_name.clone());
            }
        }
    }
    regions.sort();
    regions
}

/// Finds the catalog URL for a service in a region on the chosen interface (`findOpenStackEndpoint`).
pub fn find_openstack_endpoint(
    catalog: &[OpenStackCatalogService],
    service: OpenStackServiceType,
    region_name: &str,
    endpoint_interface: &str,
) -> Option<String> {
    for wanted_type in catalog_types_for(service) {
        for entry in catalog {
            if entry.service_type != *wanted_type {
                continue;
            }
            for ep in &entry.endpoints {
                if ep.region_name == region_name
                    && ep.interface_name == endpoint_interface
                    && !ep.url.is_empty()
                {
                    return Some(ep.url.clone());
                }
            }
        }
    }
    None
}

/// The regions that the catalog has `service` for at the address it has for `region_name`, by
/// name, that one among them: one service that several regions share. None where the catalog has
/// no such service for the region.
pub fn get_openstack_regions_sharing_service(
    catalog: &[OpenStackCatalogService],
    service: OpenStackServiceType,
    region_name: &str,
    endpoint_interface: &str,
) -> Vec<String> {
    let address_of = |region: &str| {
        find_openstack_endpoint(catalog, service, region, endpoint_interface)
            .map(|url| to_openstack_service_base_url(service, &url))
    };
    let Some(address) = address_of(region_name) else {
        return Vec::new();
    };
    let mut regions = get_openstack_catalog_regions(catalog);
    regions.retain(|region| address_of(region).as_ref() == Some(&address));
    regions
}

/// Normalizes a catalog service URL to the base URL expected by its collector
/// (`toOpenStackServiceBaseUrl` in `OpenStackCatalog.ts`).
pub fn to_openstack_service_base_url(service: OpenStackServiceType, catalog_url: &str) -> String {
    let trimmed = catalog_url.trim().trim_end_matches('/');
    match service {
        OpenStackServiceType::Network => {
            if trimmed.ends_with("/v2.0") {
                trimmed.to_string()
            } else {
                format!("{trimmed}/v2.0")
            }
        }
        OpenStackServiceType::Image => {
            if trimmed.ends_with("/v2") {
                trimmed.to_string()
            } else {
                format!("{trimmed}/v2")
            }
        }
        OpenStackServiceType::Identity => {
            if trimmed.ends_with("/v3") {
                trimmed.to_string()
            } else {
                format!("{trimmed}/v3")
            }
        }
        _ => trimmed.to_string(),
    }
}

/// Strips Nova's `/v2.1/...` suffix to reach Nova's root versions endpoint
/// (`getOpenStackComputeRootUrl`).
pub fn get_openstack_compute_root_url(base_url: &str) -> String {
    let Ok(mut parsed) = Url::parse(base_url) else {
        return base_url.trim_end_matches('/').to_string();
    };
    let path = parsed.path().to_string();
    if let Some(idx) = path.find("/v2") {
        let prefix = &path[..idx];
        parsed.set_path(if prefix.is_empty() { "/" } else { prefix });
    } else {
        parsed.set_path("/");
    }
    parsed.set_query(None);
    parsed.set_fragment(None);
    let mut s = parsed.to_string();
    if !s.ends_with('/') {
        s.push('/');
    }
    s
}

// =========================================================================
// Keystone v3 authentication (`OpenStackKeystone.ts`)
// =========================================================================

pub const KEYSTONE_LOGIN_TIMEOUT_IN_MS: u64 = 30_000;
const KEYSTONE_REVOKE_TIMEOUT_IN_MS: u64 = 10_000;

/// Authenticated Keystone token (`OpenStackToken` — `id` is redacted in `Debug`!).
#[derive(Clone)]
pub struct OpenStackToken {
    pub id: String,
    pub expires_at: Option<i64>,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub role_names: Vec<String>,
    pub is_admin_project: bool,
    pub is_unrestricted: bool,
    pub has_access_rules: bool,
    pub catalog: Vec<OpenStackCatalogService>,
}

impl fmt::Debug for OpenStackToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenStackToken")
            .field("id", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .field("project_id", &self.project_id)
            .field("project_name", &self.project_name)
            .field("role_names", &self.role_names)
            .field("is_admin_project", &self.is_admin_project)
            .field("is_unrestricted", &self.is_unrestricted)
            .field("has_access_rules", &self.has_access_rules)
            .field("catalog_len", &self.catalog.len())
            .finish()
    }
}

fn build_auth_body(credential: &OpenStackCredential) -> Value {
    match credential {
        OpenStackCredential::ApplicationCredential { id, secret } => json!({
            "auth": {
                "identity": {
                    "methods": ["application_credential"],
                    "application_credential": { "id": id, "secret": secret }
                }
            }
        }),
        OpenStackCredential::Password {
            username,
            password,
            user_domain_name,
            project_name,
            project_domain_name,
        } => json!({
            "auth": {
                "identity": {
                    "methods": ["password"],
                    "password": {
                        "user": {
                            "name": username,
                            "domain": { "name": user_domain_name },
                            "password": password
                        }
                    }
                },
                "scope": {
                    "project": {
                        "name": project_name,
                        "domain": { "name": project_domain_name }
                    }
                }
            }
        }),
    }
}

/// Logs in to Keystone v3 (`POST /v3/auth/tokens`) (`keystoneLogin`).
pub async fn keystone_login(
    auth_url: &str,
    credential: &OpenStackCredential,
    transport: &dyn OpenStackTransport,
    user_agent: &str,
    timeout_in_ms: Option<u64>,
) -> Result<OpenStackToken, OpenStackTransportError> {
    let url = format!("{}/v3/auth/tokens", auth_url.trim_end_matches('/'));
    let mut headers = BTreeMap::new();
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    headers.insert("Accept".to_string(), "application/json".to_string());
    headers.insert("User-Agent".to_string(), user_agent.to_string());

    let response = transport
        .send(OpenStackHttpRequest {
            method: "POST".to_string(),
            url: url.clone(),
            headers,
            body: Some(build_auth_body(credential).to_string()),
            timeout_in_ms: timeout_in_ms.unwrap_or(KEYSTONE_LOGIN_TIMEOUT_IN_MS),
        })
        .await?;

    let where_host = Url::parse(auth_url)
        .ok()
        .and_then(|u| {
            u.host_str().map(|h| match u.port() {
                Some(p) => format!("{h}:{p}"),
                None => h.to_string(),
            })
        })
        .unwrap_or_else(|| auth_url.to_string());
    let who = match credential {
        OpenStackCredential::ApplicationCredential { .. } => "application credential",
        OpenStackCredential::Password { .. } => "username and password",
    };

    if response.status == 401 {
        return Err(OpenStackTransportError::Collection {
            code: OpenStackCollectionErrorCode::InvalidCredential,
            message: format!(
                "Keystone at {where_host} refused the {who}: it is wrong, it has expired or been deleted, or its account lost its role on the project."
            ),
        });
    }

    if response.status == 403 {
        let detail = read_error_message(&response.body).unwrap_or_else(|| "HTTP 403".to_string());
        return Err(OpenStackTransportError::Collection {
            code: match credential {
                OpenStackCredential::Password { .. } => {
                    OpenStackCollectionErrorCode::WrongProjectScope
                }
                OpenStackCredential::ApplicationCredential { .. } => {
                    OpenStackCollectionErrorCode::InvalidCredential
                }
            },
            message: format!("Keystone at {where_host} would not give the {who} a token: {detail}"),
        });
    }

    if response.status == 429 || response.status >= 500 {
        let quote = read_error_message(&response.body)
            .map(|m| format!(": {m}"))
            .unwrap_or_else(|| ".".to_string());
        return Err(OpenStackTransportError::Collection {
            code: OpenStackCollectionErrorCode::KeystoneFailing,
            message: format!(
                "Keystone at {where_host} answered the login with HTTP {}{quote}",
                response.status
            ),
        });
    }

    if response.status != 200 && response.status != 201 {
        return Err(OpenStackTransportError::Collection {
            code: OpenStackCollectionErrorCode::NotKeystone,
            message: format!(
                "{auth_url} is not Keystone: it answered a login with HTTP {}. Enter the auth_url from your clouds.yaml or openrc file.",
                response.status
            ),
        });
    }

    let token_id = response
        .header("x-subject-token")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OpenStackTransportError::Collection {
            code: OpenStackCollectionErrorCode::NotKeystone,
            message: format!(
                "{auth_url} is not Keystone: its login answer held no token. Enter the auth_url from your clouds.yaml or openrc file."
            ),
        })?
        .to_string();

    let parsed: Value = serde_json::from_str(&response.body).map_err(|_| {
        OpenStackTransportError::Collection {
            code: OpenStackCollectionErrorCode::NotKeystone,
            message: format!(
                "{auth_url} is not Keystone: its login answer was not JSON. Enter the auth_url from your clouds.yaml or openrc file."
            ),
        }
    })?;

    let token_obj = parsed
        .get("token")
        .and_then(Value::as_object)
        .ok_or_else(|| OpenStackTransportError::Collection {
            code: OpenStackCollectionErrorCode::NotKeystone,
            message: format!(
                "{auth_url} is not Keystone: its login answer held no token object. Enter the auth_url from your clouds.yaml or openrc file."
            ),
        })?;

    let expires_at = parse_openstack_utc_ms(token_obj.get("expires_at").and_then(Value::as_str));
    let project = token_obj.get("project").and_then(Value::as_object);
    let project_id = project
        .and_then(|p| p.get("id"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let project_name = project
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let is_admin_project = token_obj
        .get("is_admin_project")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let role_names = token_obj
        .get("roles")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|r| r.get("name").and_then(Value::as_str))
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let app_cred = token_obj
        .get("application_credential")
        .and_then(Value::as_object);
    let is_unrestricted = app_cred
        .and_then(|ac| ac.get("restricted"))
        .and_then(Value::as_bool)
        .map(|restricted| !restricted)
        .unwrap_or(false);
    let has_access_rules = app_cred
        .and_then(|ac| ac.get("access_rules"))
        .and_then(Value::as_array)
        .is_some_and(|rules| !rules.is_empty());

    let mut catalog = Vec::new();
    if let Some(entries) = token_obj.get("catalog").and_then(Value::as_array) {
        for entry in entries {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let service_type = obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let mut endpoints = Vec::new();
            if let Some(eps) = obj.get("endpoints").and_then(Value::as_array) {
                for ep in eps {
                    let Some(ep_obj) = ep.as_object() else {
                        continue;
                    };
                    let interface_name = ep_obj
                        .get("interface")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let region_name = ep_obj
                        .get("region_id")
                        .or_else(|| ep_obj.get("region"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let ep_url = ep_obj
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    if !ep_url.is_empty() {
                        endpoints.push(OpenStackCatalogEndpoint {
                            interface_name,
                            region_name,
                            url: ep_url,
                        });
                    }
                }
            }
            if !service_type.is_empty() {
                catalog.push(OpenStackCatalogService {
                    service_type,
                    name,
                    endpoints,
                });
            }
        }
    }

    Ok(OpenStackToken {
        id: token_id,
        expires_at,
        project_id,
        project_name,
        role_names,
        is_admin_project,
        is_unrestricted,
        has_access_rules,
        catalog,
    })
}

/// On a password 401 during connection test, retries unscoped to tell a bad project scope apart
/// from a bad password (`diagnosePasswordScope` in `OpenStackKeystone.ts`).
pub async fn diagnose_password_scope(
    auth_url: &str,
    credential: &OpenStackCredential,
    transport: &dyn OpenStackTransport,
    user_agent: &str,
) -> Option<OpenStackTransportError> {
    let OpenStackCredential::Password {
        username,
        password,
        user_domain_name,
        project_name,
        project_domain_name,
    } = credential
    else {
        return None;
    };

    let url = format!("{}/v3/auth/tokens", auth_url.trim_end_matches('/'));
    let mut headers = BTreeMap::new();
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    headers.insert("Accept".to_string(), "application/json".to_string());
    headers.insert("User-Agent".to_string(), user_agent.to_string());

    let body = json!({
        "auth": {
            "identity": {
                "methods": ["password"],
                "password": {
                    "user": {
                        "name": username,
                        "domain": { "name": user_domain_name },
                        "password": password
                    }
                }
            }
        }
    });

    let resp = transport
        .send(OpenStackHttpRequest {
            method: "POST".to_string(),
            url,
            headers,
            body: Some(body.to_string()),
            timeout_in_ms: KEYSTONE_LOGIN_TIMEOUT_IN_MS,
        })
        .await
        .ok()?;

    if !(200..300).contains(&resp.status) {
        return None;
    }

    if let Some(tok) = resp.header("x-subject-token") {
        revoke_keystone_token(auth_url, tok, transport, user_agent).await;
    }

    Some(OpenStackTransportError::Collection {
        code: OpenStackCollectionErrorCode::WrongProjectScope,
        message: format!(
            "The username and password worked, and Keystone refused project {project_name} in domain {project_domain_name}. Check the project name, its domain, and that this user has a role on it."
        ),
    })
}

/// Best-effort token revocation (`DELETE /v3/auth/tokens`) (`revokeKeystoneToken`).
pub async fn revoke_keystone_token(
    auth_url: &str,
    token_id: &str,
    transport: &dyn OpenStackTransport,
    user_agent: &str,
) {
    let url = format!("{}/v3/auth/tokens", auth_url.trim_end_matches('/'));
    let mut headers = BTreeMap::new();
    headers.insert("X-Auth-Token".to_string(), token_id.to_string());
    headers.insert("X-Subject-Token".to_string(), token_id.to_string());
    headers.insert("User-Agent".to_string(), user_agent.to_string());
    let _ = transport
        .send(OpenStackHttpRequest {
            method: "DELETE".to_string(),
            url,
            headers,
            body: None,
            timeout_in_ms: KEYSTONE_REVOKE_TIMEOUT_IN_MS,
        })
        .await;
}

/// Asynchronous login callback used by [`OpenStackKeystoneSession`].
pub type KeystoneLoginFn = Arc<
    dyn Fn()
            -> Pin<Box<dyn Future<Output = Result<OpenStackToken, OpenStackTransportError>> + Send>>
        + Send
        + Sync,
>;

/// Single-flight token session shared across services during one collection/run
/// (`OpenStackKeystoneSession` in `OpenStackKeystone.ts`).
pub struct OpenStackKeystoneSession {
    state: Mutex<SessionInner>,
    renew_lock: AsyncMutex<()>,
    login: KeystoneLoginFn,
}

struct SessionInner {
    token: OpenStackToken,
    is_fresh: bool,
    refused_reads: HashSet<String>,
    renewal_failure: Option<OpenStackTransportError>,
}

impl fmt::Debug for OpenStackKeystoneSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenStackKeystoneSession").finish()
    }
}

impl OpenStackKeystoneSession {
    pub fn new(
        token: OpenStackToken,
        is_fresh: bool,
        refused_reads: HashSet<String>,
        login: KeystoneLoginFn,
    ) -> Self {
        Self {
            state: Mutex::new(SessionInner {
                token,
                is_fresh,
                refused_reads,
                renewal_failure: None,
            }),
            renew_lock: AsyncMutex::new(()),
            login,
        }
    }

    pub fn get_token(&self) -> OpenStackToken {
        self.state.lock().token.clone()
    }

    pub fn is_known_refused(&self, read_key: &str) -> bool {
        self.state.lock().refused_reads.contains(read_key)
    }

    pub fn mark_refused(&self, read_key: &str) {
        self.state.lock().refused_reads.insert(read_key.to_string());
    }

    pub fn get_refused_reads(&self) -> HashSet<String> {
        self.state.lock().refused_reads.clone()
    }

    pub fn get_renewal_failure(&self) -> Option<OpenStackTransportError> {
        self.state.lock().renewal_failure.clone()
    }

    /// Renews the token once if `failed_token_id` is still current and we have not already
    /// logged in fresh during this collection (`renew` in `OpenStackKeystone.ts`).
    pub async fn renew(&self, failed_token_id: &str) -> bool {
        let _guard = self.renew_lock.lock().await;
        {
            let inner = self.state.lock();
            if inner.token.id != failed_token_id {
                return true;
            }
            if inner.is_fresh || inner.renewal_failure.is_some() {
                return false;
            }
        }
        match (self.login)().await {
            Ok(fresh) => {
                let mut inner = self.state.lock();
                inner.token = fresh;
                inner.is_fresh = true;
                inner.refused_reads.clear();
                true
            }
            Err(err) => {
                let mut inner = self.state.lock();
                inner.renewal_failure = Some(err);
                false
            }
        }
    }
}

// =========================================================================
// Backoff (`OpenStackBackoff.ts`)
// =========================================================================

pub const MAX_ATTEMPTS_PER_REQUEST: usize = 3;
pub const RETRY_BASE_DELAY_IN_MS: u64 = 1_000;
pub const MAX_RETRY_DELAY_IN_MS: u64 = 30_000;
pub const BACKOFF_BASE_IN_MS: u64 = 60_000;
pub const REFUSED_CREDENTIAL_BACKOFF_BASE_IN_MS: u64 = 5 * 60_000;
pub const MAX_BACKOFF_IN_MS: u64 = 30 * 60_000;
pub const MAX_REFUSED_CREDENTIAL_BACKOFF_IN_MS: u64 = 60 * 60_000;
const JITTER_FRACTION: f64 = 0.2;
const MAX_BACKOFF_ENTRIES: usize = 2_000;

/// Parses RFC 9110 `Retry-After` (whole seconds or HTTP date) (`parseRetryAfter`).
pub fn parse_retry_after_ms(value: Option<&str>, now_ms: i64) -> Option<u64> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.bytes().all(|b| b.is_ascii_digit()) {
        let secs: u64 = raw.parse().ok()?;
        return Some(secs.saturating_mul(1_000).max(1_000));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(raw) {
        let diff = dt.timestamp_millis().saturating_sub(now_ms).max(1_000);
        return Some(diff as u64);
    }
    None
}

/// Delay before retrying a 429/5xx request (`computeRetryDelayInMs`).
pub fn compute_retry_delay_in_ms(
    attempt: usize,
    retry_after: Option<&str>,
    now_ms: i64,
    random: f64,
) -> u64 {
    if let Some(asked) = parse_retry_after_ms(retry_after, now_ms) {
        return asked.min(MAX_RETRY_DELAY_IN_MS);
    }
    let exp = attempt.saturating_sub(1).min(10) as u32;
    let ceiling = RETRY_BASE_DELAY_IN_MS
        .saturating_mul(1u64 << exp)
        .min(MAX_RETRY_DELAY_IN_MS) as f64;
    (ceiling / 2.0 + (ceiling / 2.0) * random.clamp(0.0, 1.0)).round() as u64
}

/// Delay before trying a failing service/Keystone again (`computeBackoffInMs`).
pub fn compute_backoff_in_ms(failures: usize, base_in_ms: u64, max_in_ms: u64, random: f64) -> u64 {
    let exp = failures.saturating_sub(1).min(20) as u32;
    let delay = base_in_ms.saturating_mul(1u64 << exp).min(max_in_ms) as f64;
    let jitter = 1.0 - JITTER_FRACTION + 2.0 * JITTER_FRACTION * random.clamp(0.0, 1.0);
    (delay * jitter).round().max(1.0) as u64
}

#[derive(Debug, Clone)]
pub struct OpenStackBackoffEntry {
    pub failures: usize,
    pub next_try_at: i64,
    pub code: OpenStackCollectionErrorCode,
    pub message: String,
    pub presented_certificate: Option<OpenStackPresentedCertificate>,
}

/// Bounded FIFO backoff memory (`OpenStackBackoffMemory`).
#[derive(Debug, Default)]
pub struct OpenStackBackoffMemory {
    inner: Mutex<BackoffInner>,
}

#[derive(Debug, Default)]
struct BackoffInner {
    entries: HashMap<String, OpenStackBackoffEntry>,
    order: VecDeque<String>,
}

impl OpenStackBackoffMemory {
    pub fn check(&self, key: &str, now_ms: i64) -> Option<OpenStackBackoffEntry> {
        let guard = self.inner.lock();
        let entry = guard.entries.get(key)?;
        if entry.next_try_at <= now_ms {
            None
        } else {
            Some(entry.clone())
        }
    }
}

/// Backoff parameters and failure metadata for [`OpenStackBackoffMemory::record_failure`].
#[derive(Debug, Clone)]
pub struct OpenStackBackoffFailure<'a> {
    pub key: &'a str,
    pub now_ms: i64,
    pub random: f64,
    pub base_in_ms: u64,
    pub max_in_ms: u64,
    pub code: OpenStackCollectionErrorCode,
    pub message: String,
    pub presented_certificate: Option<OpenStackPresentedCertificate>,
}

impl OpenStackBackoffMemory {
    pub fn record_failure(&self, failure: OpenStackBackoffFailure<'_>) -> OpenStackBackoffEntry {
        let OpenStackBackoffFailure {
            key,
            now_ms,
            random,
            base_in_ms,
            max_in_ms,
            code,
            message,
            presented_certificate,
        } = failure;
        let mut guard = self.inner.lock();
        let failures = guard.entries.get(key).map(|e| e.failures).unwrap_or(0) + 1;
        let delay = compute_backoff_in_ms(failures, base_in_ms, max_in_ms, random) as i64;
        let entry = OpenStackBackoffEntry {
            failures,
            next_try_at: now_ms.saturating_add(delay),
            code,
            message,
            presented_certificate,
        };
        guard.entries.insert(key.to_string(), entry.clone());
        guard.order.retain(|k| k != key);
        guard.order.push_back(key.to_string());
        while guard.entries.len() > MAX_BACKOFF_ENTRIES {
            if let Some(oldest) = guard.order.pop_front() {
                guard.entries.remove(&oldest);
            } else {
                break;
            }
        }
        entry
    }

    pub fn record_success(&self, key: &str) {
        let mut guard = self.inner.lock();
        guard.entries.remove(key);
        guard.order.retain(|k| k != key);
    }

    pub fn clear(&self) {
        let mut guard = self.inner.lock();
        guard.entries.clear();
        guard.order.clear();
    }
}

// =========================================================================
// Collector Memory (`OpenStackCollectorMemory.ts`)
// =========================================================================

pub const TOKEN_EXPIRY_MARGIN_IN_MS: i64 = 5 * 60_000;
pub const TOKEN_UNKNOWN_EXPIRY_IN_MS: i64 = 30 * 60_000;
pub const INSTANCE_STATE_IDLE_TIMEOUT_IN_MS: i64 = 60 * 60_000;
const MAX_CACHED_SESSIONS: usize = 500;
const MAX_CACHED_INSTANCE_STATES: usize = 32;
const MAX_REMEMBERED_VALUES: usize = 2_000;

/// Hashes `[cloud_id, auth_url, credential, sorted_fingerprints]` (`getOpenStackCredentialKey`).
pub fn get_openstack_credential_key(
    cloud_id: &str,
    auth_url: &str,
    credential: &OpenStackCredential,
    trusted_fingerprints: &[String],
) -> String {
    let mut sorted_fps = trusted_fingerprints.to_vec();
    sorted_fps.sort();
    let payload = json!([cloud_id, auth_url, credential, sorted_fps]).to_string();
    hex::encode(Sha256::digest(payload.as_bytes()))
}

#[derive(Debug, Clone)]
pub struct OpenStackCachedSession {
    pub token: OpenStackToken,
    pub refused_reads: HashSet<String>,
    pub valid_until: i64,
}

/// Cached Nova server list for `changes-since` incremental reads (`OpenStackInstanceState`).
#[derive(Debug, Clone)]
pub struct OpenStackInstanceState {
    pub servers: HashMap<String, crate::openstack::inventory::NovaServerRecord>,
    pub last_full_read_at: i64,
    pub cursor: String,
    pub is_own_project_only: bool,
    pub last_used_at: i64,
}

struct RememberedEntry {
    value: Arc<dyn std::any::Any + Send + Sync>,
    remembered_at: i64,
}

/// Bounded in-memory cache shared across collections of a probe (`OpenStackCollectorMemory`).
pub struct OpenStackCollectorMemory {
    pub backoff: OpenStackBackoffMemory,
    sessions: Mutex<BoundedMap<OpenStackCachedSession>>,
    instance_states: Mutex<BoundedMap<OpenStackInstanceState>>,
    values: Mutex<BoundedMap<RememberedEntry>>,
}

struct BoundedMap<V> {
    map: HashMap<String, V>,
    order: VecDeque<String>,
    cap: usize,
}

impl<V> BoundedMap<V> {
    fn new(cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            cap,
        }
    }

    fn insert(&mut self, key: String, val: V) {
        self.order.retain(|k| k != &key);
        self.map.insert(key.clone(), val);
        self.order.push_back(key);
        while self.map.len() > self.cap {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn remove(&mut self, key: &str) {
        self.map.remove(key);
        self.order.retain(|k| k != key);
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

impl fmt::Debug for OpenStackCollectorMemory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenStackCollectorMemory")
            .field("sessions", &self.sessions.lock().map.len())
            .field("instance_states", &self.instance_states.lock().map.len())
            .field("values", &self.values.lock().map.len())
            .finish()
    }
}

impl Default for OpenStackCollectorMemory {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenStackCollectorMemory {
    pub fn new() -> Self {
        Self {
            backoff: OpenStackBackoffMemory::default(),
            sessions: Mutex::new(BoundedMap::new(MAX_CACHED_SESSIONS)),
            instance_states: Mutex::new(BoundedMap::new(MAX_CACHED_INSTANCE_STATES)),
            values: Mutex::new(BoundedMap::new(MAX_REMEMBERED_VALUES)),
        }
    }

    pub fn get_session(&self, key: &str, now_ms: i64) -> Option<OpenStackCachedSession> {
        let mut guard = self.sessions.lock();
        let valid = guard.map.get(key).is_some_and(|s| now_ms < s.valid_until);
        if !valid {
            guard.remove(key);
            return None;
        }
        guard.map.get(key).cloned()
    }

    pub fn set_session(
        &self,
        key: String,
        token: OpenStackToken,
        refused_reads: HashSet<String>,
        now_ms: i64,
    ) {
        let valid_until = match token.expires_at {
            Some(exp) => exp - TOKEN_EXPIRY_MARGIN_IN_MS,
            None => now_ms + TOKEN_UNKNOWN_EXPIRY_IN_MS,
        };
        self.sessions.lock().insert(
            key,
            OpenStackCachedSession {
                token,
                refused_reads,
                valid_until,
            },
        );
    }

    pub fn forget_session(&self, key: &str) {
        self.sessions.lock().remove(key);
    }

    pub fn get_instance_state(&self, key: &str, now_ms: i64) -> Option<OpenStackInstanceState> {
        let mut guard = self.instance_states.lock();
        let fresh = guard
            .map
            .get(key)
            .is_some_and(|s| now_ms - s.last_used_at <= INSTANCE_STATE_IDLE_TIMEOUT_IN_MS);
        if !fresh {
            guard.remove(key);
            return None;
        }
        guard.map.get(key).cloned()
    }

    pub fn set_instance_state(&self, key: String, state: OpenStackInstanceState) {
        self.instance_states.lock().insert(key, state);
    }

    pub fn remember<T: Send + Sync + 'static>(&self, key: String, value: T, now_ms: i64) {
        self.values.lock().insert(
            key,
            RememberedEntry {
                value: Arc::new(value),
                remembered_at: now_ms,
            },
        );
    }

    pub fn recall<T: Clone + Send + Sync + 'static>(
        &self,
        key: &str,
        max_age_in_ms: i64,
        now_ms: i64,
    ) -> Option<T> {
        let guard = self.values.lock();
        let entry = guard.map.get(key)?;
        if now_ms - entry.remembered_at > max_age_in_ms {
            return None;
        }
        entry.value.downcast_ref::<T>().cloned()
    }

    pub fn clear(&self) {
        self.backoff.clear();
        self.sessions.lock().clear();
        self.instance_states.lock().clear();
        self.values.lock().clear();
    }
}
