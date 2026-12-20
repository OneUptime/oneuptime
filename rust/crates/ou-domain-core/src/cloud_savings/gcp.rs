//! Google Cloud (Node's `Cloud/GcpSavingsActions.ts`), on Compute Engine's API (v1),
//! signed in as the connection's service account:
//!
//! - StopInstance: `instances.stop`, undone with `instances.start`.
//! - DeleteVolume: an unattached disk (a zone's or a Region's) deleted once its final
//!   snapshot is READY; made again from it with `disks.insert`, of its name, type and
//!   size, with its labels.
//! - ReleaseAddress, DeleteImage: an address used by nothing (a Region's or a global one)
//!   or an image deleted. Never undone.
//! - ResizeInstance: stopped and waited for, `instances.setMachineType`, started again when
//!   it was running; undone the same way back.
//!
//! Each write is an operation Google runs on its own; it is never polled. The next step
//! reads the resource itself instead - a snapshot READY, an instance TERMINATED, its
//! machine type changed - so a step that waits goes on from what the resource is. A
//! refusal says which permission the service account lacks and which setting grants it;
//! anything else is said in Google's words. A connection that names its projects changes
//! nothing outside them.

use super::cloud::{
    capitalized, final_snapshot_name, js_number, js_string, kept_text, number_json, scrub,
    split_list, text_at, CloudError, ConnectionSettings, FailureKind, StepOutcome, ACTION_TAG_KEY,
};
use super::clouds::{needs, not_made, Clouds, Run, CANNOT_BE_UNDONE};
use super::plan::{DELETE_IMAGE, DELETE_VOLUME, RELEASE_ADDRESS, RESIZE_INSTANCE, STOP_INSTANCE};
use super::target::{GCP, TYPE_ADDRESS, TYPE_IMAGE, TYPE_INSTANCE, TYPE_VOLUME};
use crate::live_clients::sign_gcp_service_account_jwt;
use chrono::Utc;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::Method;
use serde_json::{json, Map, Value};

const PROVIDER_TITLE: &str = "Google Cloud";
/// What a savings change needs: Compute Engine's read and write scope, the narrowest that
/// lets it stop, delete and resize.
pub const COMPUTE_SCOPE: &str = "https://www.googleapis.com/auth/compute";
/// A snapshot not found yet this many waits after it was asked for has failed.
const SNAPSHOT_NOT_FOUND_WAITS: i64 = 3;

// The permission each call needs, named in a refusal - each one Savings actions grants.
const INSTANCE_GET: &str = "compute.instances.get";
const INSTANCE_STOP: &str = "compute.instances.stop";
const INSTANCE_START: &str = "compute.instances.start";
const INSTANCE_SET_MACHINE_TYPE: &str = "compute.instances.setMachineType";
const DISK_GET: &str = "compute.disks.get";
const DISK_CREATE_SNAPSHOT: &str = "compute.disks.createSnapshot";
const SNAPSHOT_CREATE: &str = "compute.snapshots.create";
const SNAPSHOT_GET: &str = "compute.snapshots.get";
const DISK_DELETE: &str = "compute.disks.delete";
const DISK_CREATE: &str = "compute.disks.create";
const SNAPSHOT_USE_READ_ONLY: &str = "compute.snapshots.useReadOnly";
const ADDRESS_GET: &str = "compute.addresses.get";
const ADDRESS_DELETE: &str = "compute.addresses.delete";
const GLOBAL_ADDRESS_GET: &str = "compute.globalAddresses.get";
const GLOBAL_ADDRESS_DELETE: &str = "compute.globalAddresses.delete";
const IMAGE_GET: &str = "compute.images.get";
const IMAGE_DELETE: &str = "compute.images.delete";

/// Every permission these calls need: a refusal that names one of them (as Google's
/// "Required 'compute.snapshots.create' permission" does) is said with that one, since one
/// call can need two.
const PERMISSIONS: [&str; 17] = [
    INSTANCE_GET,
    INSTANCE_STOP,
    INSTANCE_START,
    INSTANCE_SET_MACHINE_TYPE,
    DISK_GET,
    DISK_CREATE_SNAPSHOT,
    SNAPSHOT_CREATE,
    SNAPSHOT_GET,
    DISK_DELETE,
    DISK_CREATE,
    SNAPSHOT_USE_READ_ONLY,
    ADDRESS_GET,
    ADDRESS_DELETE,
    GLOBAL_ADDRESS_GET,
    GLOBAL_ADDRESS_DELETE,
    IMAGE_GET,
    IMAGE_DELETE,
];

/// The one permission only the resize choice grants.
const RESIZE_PERMISSIONS: [&str; 1] = [INSTANCE_SET_MACHINE_TYPE];

/// Up, or on its way up: a stop is what makes it down.
const UP_STATES: [&str; 3] = ["RUNNING", "PROVISIONING", "STAGING"];
/// Down: Google bills none of its compute.
const DOWN_STATES: [&str; 2] = ["TERMINATED", "STOPPED"];

/// `encodeURIComponent`'s set: everything but letters, digits and `-_.!~*'()`.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

struct GcpCall {
    token: String,
    /// The project the resource is in.
    project: String,
    /// Where it is: `["zones", z]`, `["regions", r]` or `["global"]`.
    place: Vec<String>,
    /// What the resource is called in a sentence: "instance web-1", "disk data-old".
    what: String,
}

fn describe(target_type: &str, id: &str) -> String {
    match target_type {
        TYPE_INSTANCE => format!("instance {id}"),
        TYPE_VOLUME => format!("disk {id}"),
        TYPE_ADDRESS => format!("address {id}"),
        TYPE_IMAGE => format!("image {id}"),
        _ => id.to_string(),
    }
}

/// The service account key's fields a sign-in needs.
#[derive(Clone)]
pub struct GcpKey {
    /// Service account email.
    pub client_email: String,
    /// PEM private key.
    pub private_key: String,
    /// Token endpoint URI.
    pub token_uri: String,
    /// Default GCP project ID from the key file.
    pub project_id: String,
}

impl std::fmt::Debug for GcpKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GcpKey")
            .field("client_email", &self.client_email)
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

/// Reads and validates a GCP service account JSON key from connection settings.
pub fn read_key(settings: &ConnectionSettings) -> Result<GcpKey, CloudError> {
    let raw = {
        let json = settings.secret_text("serviceAccountJson");
        if json.is_empty() {
            settings.secret_text("serviceAccountKey")
        } else {
            json
        }
    };
    if raw.is_empty() {
        return Err(CloudError::settings(
            "Service account key (JSON) is required.",
        ));
    }
    let parsed: Value = serde_json::from_str(&raw).map_err(|_| {
        CloudError::settings("Service account key must be the JSON file Google Cloud gave.")
    })?;
    let text = |key: &str| {
        parsed
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    };
    let key = GcpKey {
        client_email: text("client_email"),
        private_key: text("private_key"),
        token_uri: {
            let uri = text("token_uri");
            if uri.is_empty() {
                "https://oauth2.googleapis.com/token".to_string()
            } else {
                uri
            }
        },
        project_id: text("project_id"),
    };
    if key.client_email.is_empty() || key.private_key.is_empty() {
        return Err(CloudError::settings(
            "Service account key must have client_email and private_key.",
        ));
    }
    let token_host_ok = url::Url::parse(&key.token_uri)
        .ok()
        .filter(|u| u.scheme() == "https")
        .and_then(|u| u.host_str().map(str::to_lowercase))
        .is_some_and(|host| host == "oauth2.googleapis.com" || host.ends_with(".googleapis.com"));
    if !token_host_ok {
        return Err(CloudError::settings(
            "Service account token_uri must be a valid HTTPS Google endpoint.",
        ));
    }
    Ok(key)
}

/// Broad scope for Google Cloud APIs whose IAM role gates permissions (such as Cloud Armor +
/// Network Security + Resource Manager `testIamPermissions`).
pub const CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";

/// Returns the service account `client_email` from a GCP connection's settings.
pub fn service_account_email(settings: &ConnectionSettings) -> Result<String, CloudError> {
    Ok(read_key(settings)?.client_email)
}

async fn sign_in(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    key: &GcpKey,
) -> Result<String, CloudError> {
    sign_in_with_scope(clouds, settings, key, COMPUTE_SCOPE).await
}

/// Signs the GCP service account in for an arbitrary OAuth `scope`, caching tokens until expiry.
pub async fn sign_in_with_scope(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    key: &GcpKey,
    scope: &str,
) -> Result<String, CloudError> {
    sign_in_with_scope(clouds, settings, key, COMPUTE_SCOPE).await
}

async fn sign_in_with_scope(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    key: &Key,
    scope: &str,
) -> Result<String, CloudError> {
    let cache_key = format!(
        "gcp|{}|{}|{scope}",
        settings.connection_id, key.client_email
    );
    if let Some(token) = clouds.kept_token(&cache_key) {
        return Ok(token);
    }
    let assertion = sign_gcp_service_account_jwt(
        &key.client_email,
        &key.private_key,
        &key.token_uri,
        scope,
        Utc::now().timestamp(),
    )
    .map_err(CloudError::settings)?;
    let form = format!(
        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={}",
        utf8_percent_encode(&assertion, NON_ALPHANUMERIC)
    );
    let response = clouds
        .http
        .post(clouds.endpoints.gcp_token(&key.token_uri))
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(form)
        .send()
        .await
        .map_err(|e| CloudError::unreachable(PROVIDER_TITLE, "token request", &e))?;
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let description = parsed
            .get("error_description")
            .or_else(|| parsed.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut error = CloudError::from_status(
            scrub(
                &format!(
                    "Google did not sign the service account in (HTTP {status}): {description}"
                ),
                &[&key.private_key, &assertion],
            ),
            status,
            scrub(&body, &[&key.private_key, &assertion]),
        );
        if matches!(status, 400 | 401) {
            error.kind = FailureKind::Authentication;
        }
        return Err(error);
    }
    let token = parsed
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if token.is_empty() {
        return Err(CloudError::settings(
            "Google did not return an access token.",
        ));
    }
    let expires_in = parsed
        .get("expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(3600);
    clouds.keep_token(cache_key, &token, expires_in);
    Ok(token)
}

/// Sends one authenticated Google Cloud API request using the `cloud-platform` scope, retrying
/// transient `429`/`5xx` answers.
#[allow(clippy::too_many_arguments)]
pub async fn request_json(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    method: Method,
    url: &str,
    body: Option<&Value>,
    step: &str,
    provider_title: &str,
) -> Result<Value, CloudError> {
    let key = read_key(settings)?;
    let token = sign_in_with_scope(clouds, settings, &key, CLOUD_PLATFORM_SCOPE).await?;
    let payload = body.map(Value::to_string);
    let secrets: [&str; 2] = [&key.private_key, &token];
    let safe_to_repeat = method == Method::GET;
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let mut req = clouds
            .http
            .request(method.clone(), url)
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(payload) = &payload {
            req = req
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(payload.clone());
        }
        let sent = req.send().await;
        let response = match sent {
            Ok(response) => response,
            Err(error) => {
                if safe_to_repeat && attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(provider_title, step, &error));
            }
        };
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            let parsed = if text.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({}))
            };
            return Ok(parsed);
        }
        if (status == 429 || matches!(status, 500 | 502 | 503 | 504)) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .map(|m| m.trim().to_string())
            })
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| text.chars().take(500).collect());
        return Err(CloudError::from_status(
            scrub(
                &format!("{provider_title} {step} failed with HTTP {status}: {detail}"),
                &secrets,
            ),
            status,
            scrub(&text, &secrets),
        ));
    }
}

/// The resource a change is made to, in a project the connection reads, and a token of
/// the narrowest scope that may change it.
async fn open(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    run: &Run<'_>,
) -> Result<GcpCall, CloudError> {
    let target = run.target;
    let what = describe(&target.target_type, &target.id);
    let key = read_key(settings)?;
    let named = split_list(&settings.config_text("projectIds"));
    let organization = settings.config_text("readScope") == "organization";
    let projects: Vec<String> = if !named.is_empty() {
        named.clone()
    } else if key.project_id.is_empty() {
        Vec::new()
    } else {
        vec![key.project_id.clone()]
    };
    if projects.is_empty() && !organization {
        return Err(CloudError::settings(
            "The key names no project: list the projects to read under Projects.",
        ));
    }
    if target.provider != GCP || target.account.is_empty() {
        return Err(CloudError::settings(format!(
            "{} is not a Google Cloud resource OneUptime can change.",
            capitalized(&what)
        )));
    }
    let allowed: Vec<String> = if named.is_empty() && organization {
        Vec::new()
    } else {
        projects
    };
    if !allowed.is_empty() && !allowed.contains(&target.account) {
        return Err(CloudError::settings(format!(
            "{} is in project {}, which this connection does not read.",
            capitalized(&what),
            target.account
        )));
    }
    let place: Vec<String> = match target.gcp_scope.as_deref() {
        Some("region") => vec!["regions".to_string(), target.location.clone()],
        Some("global") => vec!["global".to_string()],
        _ => vec!["zones".to_string(), target.location.clone()],
    };
    let token = sign_in(clouds, settings, &key).await?;
    Ok(GcpCall {
        token,
        project: target.account.clone(),
        place,
        what,
    })
}

impl GcpCall {
    /// A path under the project, each part encoded: "projects/p/zones/z/instances/web-1".
    fn path_of(&self, parts: &[&str]) -> String {
        ["projects", self.project.as_str()]
            .iter()
            .chain(parts)
            .map(|part| utf8_percent_encode(part, COMPONENT).to_string())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// A path under where the resource is - its zone, its Region, or global - each part
    /// encoded: "projects/p/zones/z/disks/data-old".
    fn placed(&self, parts: &[&str]) -> String {
        let mut all: Vec<&str> = self.place.iter().map(String::as_str).collect();
        all.extend_from_slice(parts);
        self.path_of(&all)
    }
}

/// What Google said of a failure, in its own words, and the reason it gave.
fn google_error_of(error: &CloudError) -> (String, String) {
    let body = serde_json::from_str::<Value>(&error.body).unwrap_or(Value::Null);
    let message = text_at(body.pointer("/error/message"));
    if message.is_empty() {
        return (error.message.clone(), String::new());
    }
    let reason = text_at(body.pointer("/error/errors/0/reason"));
    (message, reason)
}

/// What Google said of a failure, in its own words.
pub fn google_message(error: &CloudError) -> String {
    google_error_of(error).0
}

/// Classifies a GCP 403 error that says the API is disabled as `FailureKind::Settings` with the
/// `gcloud services enable` command hint (`GcpInventoryClient.classify`).
pub fn classify_gcp_error(mut error: CloudError, api: &str) -> CloudError {
    let body = error.body.to_lowercase();
    if error.status == Some(403)
        && (body.contains("has not been used") || body.contains("is disabled"))
    {
        if !api.is_empty() {
            error.message = format!(
                "{} Turn it on for the project: gcloud services enable {api}",
                error.message
            );
        }
        error.kind = FailureKind::Settings;
    } else if error.status == Some(403) {
        error.kind = FailureKind::Permission;
    }
    error
}

/// Sends an authenticated HTTP request to a Google Cloud API endpoint, streaming up to
/// `max_body_bytes` bytes when specified.
#[allow(clippy::too_many_arguments)]
pub async fn send_gcp_http(
    clouds: &Clouds,
    token: &str,
    method: Method,
    url: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&[u8]>,
    step: &str,
    api: &str,
    max_body_bytes: Option<usize>,
    safe_to_repeat: bool,
) -> Result<Vec<u8>, CloudError> {
    let mut attempt = 0u32;
    'retry: loop {
        attempt += 1;
        let mut builder = clouds.http.request(method.clone(), url).bearer_auth(token);
        for (name, value) in extra_headers {
            builder = builder.header(*name, *value);
        }
        if let Some(payload) = body {
            builder = builder.body(payload.to_vec());
        } else if method == Method::POST {
            builder = builder.body(Vec::<u8>::new());
        }
        let mut response = match builder.send().await {
            Ok(response) => response,
            Err(error) => {
                if safe_to_repeat && attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue 'retry;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
            }
        };
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(std::time::Duration::from_secs);
        if (200..300).contains(&status) {
            return match max_body_bytes {
                Some(limit) => {
                    let mut out: Vec<u8> = Vec::new();
                    while out.len() < limit {
                        match response.chunk().await {
                            Ok(Some(chunk)) => {
                                let remaining = limit.saturating_sub(out.len());
                                let take = chunk.len().min(remaining);
                                out.extend_from_slice(&chunk[..take]);
                                if take < chunk.len() {
                                    break;
                                }
                            }
                            Ok(None) => break,
                            Err(error) => {
                                if safe_to_repeat && attempt < clouds.attempts {
                                    clouds.pause(attempt).await;
                                    continue 'retry;
                                }
                                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
                            }
                        }
                    }
                    Ok(out)
                }
                None => Ok(response
                    .bytes()
                    .await
                    .map(|b| b.to_vec())
                    .unwrap_or_default()),
            };
        }
        let text = response.text().await.unwrap_or_default();
        let throttled = status == 429;
        let transient = matches!(status, 500 | 502 | 503 | 504 | 529);
        if (throttled || (transient && safe_to_repeat)) && attempt < clouds.attempts {
            clouds.pause_as_asked(attempt, retry_after).await;
            continue 'retry;
        }
        let error = CloudError::from_status(String::new(), status, scrub(&text, &[token]));
        let message = google_message(&error);
        let detail = if message.is_empty() {
            text.chars().take(500).collect()
        } else {
            message
        };
        let failed = CloudError {
            message: scrub(
                &format!("{PROVIDER_TITLE} {step} failed with HTTP {status}: {detail}"),
                &[token],
            ),
            ..error
        };
        return Err(classify_gcp_error(failed, api));
    }
}

/// Sends an authenticated JSON request to a Google Cloud API endpoint.
#[allow(clippy::too_many_arguments)]
pub async fn send_gcp_json(
    clouds: &Clouds,
    token: &str,
    method: Method,
    url: &str,
    body: Option<&Value>,
    step: &str,
    api: &str,
    safe_to_repeat: bool,
) -> Result<Value, CloudError> {
    let payload = body.map(Value::to_string);
    let headers: Vec<(&str, &str)> = if payload.is_some() {
        vec![
            ("accept", "application/json"),
            ("content-type", "application/json"),
        ]
    } else {
        vec![("accept", "application/json")]
    };
    let bytes = send_gcp_http(
        clouds,
        token,
        method,
        url,
        &headers,
        payload.as_deref().map(str::as_bytes),
        step,
        api,
        None,
        safe_to_repeat,
    )
    .await?;
    Ok(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Searches all active GCP projects visible to the service account via Resource Manager v3.
pub async fn search_gcp_projects(
    clouds: &Clouds,
    token: &str,
) -> Result<Vec<(String, String)>, CloudError> {
    let mut projects = Vec::new();
    let mut page_token = String::new();
    for _ in 0..20 {
        let mut url = format!(
            "{}/projects:search?query={}&pageSize=500",
            clouds.endpoints.gcp_resource_manager(),
            utf8_percent_encode("state:ACTIVE", COMPONENT)
        );
        if !page_token.is_empty() {
            url.push_str(&format!(
                "&pageToken={}",
                utf8_percent_encode(&page_token, COMPONENT)
            ));
        }
        let answer = send_gcp_json(
            clouds,
            token,
            Method::GET,
            &url,
            None,
            "projects request",
            "cloudresourcemanager.googleapis.com",
            true,
        )
        .await?;
        for project in answer
            .get("projects")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            let id = text_at(project.get("projectId"));
            if !id.is_empty() {
                projects.push((id, text_at(project.get("displayName"))));
            }
        }
        let next = text_at(answer.get("nextPageToken"));
        if next.is_empty() || next == page_token {
            break;
        }
        page_token = next;
    }
    Ok(projects)
}

/// Whether Google answered that what was asked for is there already (409 alreadyExists).
fn is_already_there(error: &CloudError) -> bool {
    if error.status != Some(409) {
        return false;
    }
    let (message, reason) = google_error_of(error);
    reason == "alreadyExists" || message.to_lowercase().contains("already exists")
}

/// Whether Google refused because something uses the resource (400
/// resourceInUseByAnotherResource).
fn is_in_use(error: &CloudError) -> bool {
    if error.status != Some(400) {
        return false;
    }
    let (message, reason) = google_error_of(error);
    let message = message.to_lowercase();
    reason == "resourceInUseByAnotherResource"
        || message.contains("already being used by")
        || message.contains("in use")
}

/// The permission Google named in a refusal ("Required 'compute.disks.delete' permission
/// for ..."), when it is one of these calls'.
fn named_permission(message: &str) -> Option<&'static str> {
    let rest = message.split("Required '").nth(1)?;
    let (named, after) = rest.split_once('\'')?;
    if !after.starts_with(" permission")
        || named.is_empty()
        || !named.bytes().all(|b| b.is_ascii_alphabetic() || b == b'.')
    {
        return None;
    }
    PERMISSIONS.iter().copied().find(|known| *known == named)
}

/// A refusal, said with the permission the service account lacks - the one Google named,
/// when it is one of these calls' - and the setting that grants it; a resource that is
/// gone as what it is; anything else as Google said it.
fn explain(error: CloudError, what: &str, permission: &str) -> CloudError {
    if error.kind == FailureKind::Permission {
        let named = named_permission(&google_message(&error)).unwrap_or(permission);
        let level = if RESIZE_PERMISSIONS.contains(&named) {
            "\"Stop, start, clean up and resize\""
        } else {
            "on"
        };
        return CloudError {
            message: format!(
                "Google Cloud refused {named} on {what}: the service account may not do it. Set the connection's Savings actions to {level}, and run its setup command again."
            ),
            ..error
        };
    }
    if error.status == Some(404) {
        return CloudError {
            message: format!(
                "{} was not found: it may have been deleted.",
                capitalized(what)
            ),
            kind: FailureKind::Settings,
            ..error
        };
    }
    error
}

/// One Compute Engine request - a JSON body for an insert or a snapshot - sent again after
/// a failure for now: each write sets what it sets, or is refused as already done.
async fn request(
    clouds: &Clouds,
    call: &GcpCall,
    method: Method,
    path: &str,
    body: Option<&Value>,
    step: &str,
) -> Result<Value, CloudError> {
    let url = format!("{}/{path}", clouds.endpoints.gcp_compute());
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let mut builder = clouds
            .http
            .request(method.clone(), &url)
            .bearer_auth(&call.token)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(body) = body {
            builder = builder
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.to_string());
        } else if method == Method::POST {
            builder = builder.body(Vec::<u8>::new());
        }
        let response = match builder.send().await {
            Ok(response) => response,
            Err(error) => {
                if attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
            }
        };
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            return Ok(serde_json::from_str(&text).unwrap_or(Value::Null));
        }
        if matches!(status, 429 | 500 | 502 | 503 | 504) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        let error = CloudError::from_status(String::new(), status, scrub(&text, &[&call.token]));
        let message = google_message(&error);
        return Err(CloudError {
            message: scrub(
                &format!("{PROVIDER_TITLE} {step} failed with HTTP {status}: {message}"),
                &[&call.token],
            ),
            ..error
        });
    }
}

/// The name at the end of a URL: a machine type's, a disk type's, an instance's.
fn last_part_of(url: &str) -> &str {
    url.rsplit('/').next().unwrap_or(url)
}

/// A label value Google takes: lower case letters, digits, "_" and "-", at most 63 - the
/// change's id, as written.
fn label_value_of(value: &str) -> String {
    let mut label = String::new();
    let mut in_run = false;
    for c in value.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            label.push(c);
            in_run = false;
        } else if !in_run {
            label.push('-');
            in_run = true;
        }
    }
    label.chars().take(63).collect()
}

/// The texts of a JSON array, as JavaScript's `String` writes each (`readArray(...).map(String)`).
fn texts_of(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(js_string)
        .collect()
}

/// An instance, as a step reads it.
#[derive(Debug)]
struct GcpInstance {
    /// "RUNNING", "TERMINATED", ...
    status: String,
    /// "e2-standard-4", ...
    machine_type: String,
}

/// An instance, or `None` when it is gone.
async fn read_instance(
    clouds: &Clouds,
    call: &GcpCall,
    run: &Run<'_>,
) -> Result<Option<GcpInstance>, CloudError> {
    let path = call.placed(&["instances", &run.target.id]);
    match request(clouds, call, Method::GET, &path, None, "instance request").await {
        Ok(instance) => Ok(Some(GcpInstance {
            status: text_at(instance.get("status")),
            machine_type: last_part_of(&text_at(instance.get("machineType"))).to_string(),
        })),
        Err(error) if error.status == Some(404) => Ok(None),
        Err(error) => Err(explain(error, &call.what, INSTANCE_GET)),
    }
}

async fn instance_action(
    clouds: &Clouds,
    call: &GcpCall,
    run: &Run<'_>,
    stop: bool,
) -> Result<(), CloudError> {
    let path = call.placed(&[
        "instances",
        &run.target.id,
        if stop { "stop" } else { "start" },
    ]);
    request(
        clouds,
        call,
        Method::POST,
        &path,
        None,
        if stop {
            "instance stop"
        } else {
            "instance start"
        },
    )
    .await
    .map(|_| ())
    .map_err(|error| {
        explain(
            error,
            &call.what,
            if stop { INSTANCE_STOP } else { INSTANCE_START },
        )
    })
}

fn instance_gone(call: &GcpCall) -> CloudError {
    CloudError::settings(format!(
        "{} was not found: it may have been deleted.",
        capitalized(&call.what)
    ))
}

async fn stop_instance(
    clouds: &Clouds,
    call: &GcpCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let Some(instance) = read_instance(clouds, call, run).await? else {
        return Err(instance_gone(call));
    };
    let status = instance.status;
    if DOWN_STATES.contains(&status.as_str())
        || matches!(status.as_str(), "STOPPING" | "SUSPENDING" | "SUSPENDED")
    {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!(
                "{} was already stopped; nothing changed.",
                capitalized(&call.what)
            ),
        ));
    }
    if !UP_STATES.contains(&status.as_str()) {
        return Err(CloudError::settings(format!(
            "{} is {status} now, so it cannot be stopped. Try again once it is running.",
            capitalized(&call.what)
        )));
    }
    instance_action(clouds, call, run, true).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!(
            "Stopped {}. Its disks are kept, and it can be started again.",
            call.what
        ),
    ))
}

async fn start_instance(
    clouds: &Clouds,
    call: &GcpCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let Some(instance) = read_instance(clouds, call, run).await? else {
        return Err(instance_gone(call));
    };
    let status = instance.status;
    if UP_STATES.contains(&status.as_str()) {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!(
                "{} was already running; nothing changed.",
                capitalized(&call.what)
            ),
        ));
    }
    // A stop still under way: Google refuses a start until it has stopped.
    if status == "STOPPING" {
        return Ok(StepOutcome::waiting(
            run.progress,
            format!("Waiting for {} to stop.", call.what),
        ));
    }
    if !DOWN_STATES.contains(&status.as_str()) {
        return Err(CloudError::settings(format!(
            "{} is {status} now, so it was not started. Resume or start it in the Google Cloud console.",
            capitalized(&call.what)
        )));
    }
    instance_action(clouds, call, run, false).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Started {} again.", call.what),
    ))
}

/// A resize, in its steps: stop (when running), wait until stopped, set the machine type,
/// then - once the instance says it has the new type - start it again when it was running.
/// A type Google will not set starts the instance again before the failure is said.
async fn resize_instance(
    clouds: &Clouds,
    call: &GcpCall,
    run: &Run<'_>,
    to: &str,
) -> Result<StepOutcome, CloudError> {
    let what = capitalized(&call.what);
    let mut progress = run.progress.clone();
    loop {
        let step = match kept_text(&progress, "step") {
            "" => "start".to_string(),
            step => step.to_string(),
        };
        let previous = kept_text(&progress, "previous").to_string();
        let was_running = progress.get("wasRunning") == Some(&Value::Bool(true));
        match step.as_str() {
            "start" => {
                let Some(instance) = read_instance(clouds, call, run).await? else {
                    return Err(instance_gone(call));
                };
                if instance.machine_type == to {
                    return Ok(StepOutcome::done(
                        &progress,
                        false,
                        format!("{what} was already {to}; nothing changed."),
                    ));
                }
                let is_up = UP_STATES.contains(&instance.status.as_str());
                if previous.is_empty() {
                    progress.insert("previous".into(), json!(instance.machine_type));
                }
                progress.insert("wasRunning".into(), json!(is_up));
                if is_up {
                    instance_action(clouds, call, run, true).await?;
                    progress.insert("step".into(), json!("wait-stopped"));
                    return Ok(StepOutcome::waiting(
                        &progress,
                        format!("Stopping {} to resize it to {to}.", call.what),
                    ));
                }
                if instance.status == "STOPPING" {
                    progress.insert("step".into(), json!("wait-stopped"));
                    continue;
                }
                if !DOWN_STATES.contains(&instance.status.as_str()) {
                    return Err(CloudError::settings(format!(
                        "{what} is {} now, so it cannot be resized. Try again once it is running or stopped.",
                        instance.status
                    )));
                }
                progress.insert("step".into(), json!("modify"));
            }
            "wait-stopped" => {
                let Some(instance) = read_instance(clouds, call, run).await? else {
                    return Err(instance_gone(call));
                };
                if !DOWN_STATES.contains(&instance.status.as_str()) {
                    return Ok(StepOutcome::waiting(
                        &progress,
                        format!("Waiting for {} to stop.", call.what),
                    ));
                }
                progress.insert("step".into(), json!("modify"));
            }
            "modify" => {
                let path = call.placed(&["instances", &run.target.id, "setMachineType"]);
                let set = request(
                    clouds,
                    call,
                    Method::POST,
                    &path,
                    Some(&json!({
                        "machineType": format!("zones/{}/machineTypes/{to}", run.target.location)
                    })),
                    "instance machine type update",
                )
                .await;
                if let Err(error) = set {
                    // Never leave a running instance stopped because its resize failed.
                    if was_running {
                        instance_action(clouds, call, run, false).await?;
                    }
                    if error.kind != FailureKind::Permission && error.status == Some(400) {
                        return Err(CloudError::settings(format!(
                            "Google Cloud would not make {} a {to}, so it was left {}{}. {}",
                            call.what,
                            if previous.is_empty() {
                                "the size it was".to_string()
                            } else {
                                format!("a {previous}")
                            },
                            if was_running {
                                " and started again"
                            } else {
                                ""
                            },
                            google_message(&error)
                        )));
                    }
                    return Err(explain(error, &call.what, INSTANCE_SET_MACHINE_TYPE));
                }
                if !was_running {
                    return Ok(StepOutcome::done(
                        &progress,
                        true,
                        format!(
                            "Resized {} from {previous} to {to}. It was stopped, and is left stopped.",
                            call.what
                        ),
                    ));
                }
                progress.insert("step".into(), json!("start-again"));
            }
            "start-again" => {
                let Some(instance) = read_instance(clouds, call, run).await? else {
                    return Err(instance_gone(call));
                };
                // The machine type is set by an operation of Google's own: started once it has.
                if instance.machine_type != to {
                    return Ok(StepOutcome::waiting(
                        &progress,
                        format!("Waiting for Google Cloud to resize {} to {to}.", call.what),
                    ));
                }
                instance_action(clouds, call, run, false).await?;
                return Ok(StepOutcome::done(
                    &progress,
                    true,
                    format!(
                        "Resized {} from {previous} to {to}, and started it again.",
                        call.what
                    ),
                ));
            }
            _ => {
                return Ok(StepOutcome::done(
                    &progress,
                    true,
                    format!("Resized {} to {to}.", call.what),
                ))
            }
        }
    }
}

/// An unattached disk deleted, in its steps: read it (still unattached), its final
/// snapshot asked for and read until READY, then the delete. What it was is kept, to make
/// it again from the snapshot.
async fn delete_disk(
    clouds: &Clouds,
    call: &GcpCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let what = capitalized(&call.what);
    let disk_path = call.placed(&["disks", &run.target.id]);
    let deleted_already = |progress: &Map<String, Value>| {
        StepOutcome::done(
            progress,
            false,
            format!("{what} was already deleted; nothing changed."),
        )
    };
    let mut progress = run.progress.clone();
    loop {
        let step = match kept_text(&progress, "step") {
            "" => "start".to_string(),
            step => step.to_string(),
        };
        let snapshot = kept_text(&progress, "snapshotId").to_string();
        match step.as_str() {
            "start" => {
                let disk = match request(
                    clouds,
                    call,
                    Method::GET,
                    &disk_path,
                    None,
                    "disk request",
                )
                .await
                {
                    Ok(disk) => disk,
                    Err(error) if error.status == Some(404) => {
                        return Ok(deleted_already(&progress))
                    }
                    Err(error) => return Err(explain(error, &call.what, DISK_GET)),
                };
                let users = texts_of(disk.get("users"));
                let status = text_at(disk.get("status"));
                if let Some(user) = users.first() {
                    return Err(CloudError::settings(format!(
                        "{what} is attached to {} now, so it was not deleted.",
                        last_part_of(user)
                    )));
                }
                if !status.is_empty() && status != "READY" {
                    return Err(CloudError::settings(format!(
                        "{what} is {status} now, so it was not deleted."
                    )));
                }
                // Google writes a disk's size as text: "10".
                let size = js_number(disk.get("sizeGb"));
                let labels = disk
                    .get("labels")
                    .filter(|labels| labels.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                progress.insert(
                    "disk".into(),
                    json!({
                        "type": last_part_of(&text_at(disk.get("type"))),
                        "sizeGb": number_json(size),
                        "labels": labels,
                        "replicaZones": texts_of(disk.get("replicaZones")),
                    }),
                );
                let next = if run.final_snapshot {
                    "snapshot"
                } else {
                    "delete"
                };
                progress.insert("step".into(), json!(next));
            }
            "snapshot" => {
                let name = final_snapshot_name(&run.target.id, run.action_id);
                let asked = request(
                    clouds,
                    call,
                    Method::POST,
                    &format!("{disk_path}/createSnapshot"),
                    Some(&json!({
                        "name": name,
                        "description": format!(
                            "Final snapshot OneUptime took before deleting {} (savings action {}).",
                            run.target.id, run.action_id
                        ),
                        "labels": { ACTION_TAG_KEY: label_value_of(run.action_id) },
                    })),
                    "final snapshot",
                )
                .await;
                // Asked for before, its answer lost: the snapshot is the one to wait for.
                if let Err(error) = asked {
                    if !is_already_there(&error) {
                        return Err(explain(error, &call.what, DISK_CREATE_SNAPSHOT));
                    }
                }
                progress.insert("snapshotId".into(), json!(name));
                progress.insert("step".into(), json!("wait-snapshot"));
                return Ok(StepOutcome::waiting(
                    &progress,
                    format!(
                        "Taking a final snapshot of {} ({name}) before deleting it.",
                        call.what
                    ),
                ));
            }
            "wait-snapshot" => {
                let path = call.path_of(&["global", "snapshots", &snapshot]);
                let status = match request(
                    clouds,
                    call,
                    Method::GET,
                    &path,
                    None,
                    "final snapshot request",
                )
                .await
                {
                    Ok(found) => text_at(found.get("status")),
                    // Not there yet, a moment after it was asked for; gone, after a few.
                    Err(error) if error.status == Some(404) => {
                        let waits = progress.get("waits").and_then(Value::as_i64).unwrap_or(0);
                        if waits >= SNAPSHOT_NOT_FOUND_WAITS {
                            "FAILED".to_string()
                        } else {
                            "CREATING".to_string()
                        }
                    }
                    Err(error) => {
                        return Err(explain(
                            error,
                            &format!("snapshot {snapshot}"),
                            SNAPSHOT_GET,
                        ))
                    }
                };
                if status == "FAILED" {
                    return Err(CloudError::settings(format!(
                        "The final snapshot of {} failed, so the disk was not deleted.",
                        call.what
                    )));
                }
                if status != "READY" {
                    return Ok(StepOutcome::waiting(
                        &progress,
                        format!(
                            "Waiting for the final snapshot of {} ({snapshot}) to complete.",
                            call.what
                        ),
                    ));
                }
                progress.insert("step".into(), json!("delete"));
            }
            _ => {
                let deleted = request(
                    clouds,
                    call,
                    Method::DELETE,
                    &disk_path,
                    None,
                    "disk delete",
                )
                .await;
                match deleted {
                    Ok(_) => {}
                    Err(error) if error.status == Some(404) => {
                        return Ok(deleted_already(&progress))
                    }
                    Err(error) if is_in_use(&error) => {
                        return Err(CloudError::settings(format!(
                            "{what} was attached before it could be deleted, so it was kept. {}",
                            google_message(&error)
                        )))
                    }
                    Err(error) => return Err(explain(error, &call.what, DISK_DELETE)),
                }
                return Ok(StepOutcome::done(
                    &progress,
                    true,
                    if snapshot.is_empty() {
                        format!("Deleted {}. No final snapshot was taken.", call.what)
                    } else {
                        format!(
                            "Deleted {}, after a final snapshot ({snapshot}) it can be made again from.",
                            call.what
                        )
                    },
                ));
            }
        }
    }
}

/// A deleted disk made again from its final snapshot, as it was.
async fn restore_disk(
    clouds: &Clouds,
    call: &GcpCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let snapshot = kept_text(run.applied, "snapshotId");
    let disk = run
        .applied
        .get("disk")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if snapshot.is_empty() {
        return Err(CloudError::settings(
            "No final snapshot was taken before this disk was deleted, so it cannot be made again.",
        ));
    }
    if !kept_text(run.progress, "restoredId").is_empty() {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!(
                "{} was already made again from its final snapshot.",
                capitalized(&call.what)
            ),
        ));
    }
    let id = run.target.id.as_str();
    let disk_type = text_at(disk.get("type"));
    let size = js_number(disk.get("sizeGb"));
    let replica_zones = texts_of(disk.get("replicaZones"));
    let mut labels = disk
        .get("labels")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    labels.insert(
        ACTION_TAG_KEY.to_string(),
        json!(label_value_of(run.action_id)),
    );
    let mut body = Map::new();
    body.insert("name".into(), json!(id));
    body.insert(
        "sourceSnapshot".into(),
        json!(format!("global/snapshots/{snapshot}")),
    );
    if !disk_type.is_empty() {
        body.insert(
            "type".into(),
            json!(format!("{}/diskTypes/{disk_type}", call.place.join("/"))),
        );
    }
    if size > 0.0 {
        body.insert("sizeGb".into(), json!(js_string(&number_json(size))));
    }
    if !replica_zones.is_empty() {
        body.insert("replicaZones".into(), json!(replica_zones));
    }
    body.insert("labels".into(), Value::Object(labels));
    let mut progress = run.progress.clone();
    progress.insert("restoredId".into(), json!(id));
    let made = request(
        clouds,
        call,
        Method::POST,
        &call.placed(&["disks"]),
        Some(&Value::Object(body)),
        "disk restore",
    )
    .await;
    if let Err(error) = made {
        // Made before, its answer lost - or a disk of its name made since.
        if is_already_there(&error) {
            return Ok(StepOutcome::done(
                &progress,
                false,
                format!("A disk named {id} is there again already; nothing changed."),
            ));
        }
        return Err(explain(error, &call.what, DISK_CREATE));
    }
    Ok(StepOutcome::done(
        &progress,
        true,
        format!(
            "Made {} again from its final snapshot {snapshot}, in {}. Attach it where it was used.",
            call.what, run.target.location
        ),
    ))
}

async fn release_address(
    clouds: &Clouds,
    call: &GcpCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let is_global = run.target.gcp_scope.as_deref() == Some("global");
    let path = call.placed(&["addresses", &run.target.id]);
    let released_already = || {
        Ok(StepOutcome::done(
            run.progress,
            false,
            format!(
                "{} was already released; nothing changed.",
                capitalized(&call.what)
            ),
        ))
    };
    let address = match request(clouds, call, Method::GET, &path, None, "address request").await {
        Ok(address) => address,
        Err(error) if error.status == Some(404) => return released_already(),
        Err(error) => {
            return Err(explain(
                error,
                &call.what,
                if is_global {
                    GLOBAL_ADDRESS_GET
                } else {
                    ADDRESS_GET
                },
            ))
        }
    };
    let ip = text_at(address.get("address"));
    let named = if ip.is_empty() {
        call.what.clone()
    } else {
        format!("{} ({ip})", call.what)
    };
    let users = texts_of(address.get("users"));
    if text_at(address.get("status")) == "IN_USE" || !users.is_empty() {
        let user = users
            .first()
            .filter(|user| !user.is_empty())
            .map(|user| last_part_of(user))
            .unwrap_or("a resource");
        return Err(CloudError::settings(format!(
            "{} is used by {user} now, so it was not released.",
            capitalized(&named)
        )));
    }
    match request(clouds, call, Method::DELETE, &path, None, "address release").await {
        Ok(_) => {}
        Err(error) if error.status == Some(404) => return released_already(),
        Err(error) if is_in_use(&error) => {
            return Err(CloudError::settings(format!(
                "{} was put to use before it could be released, so it was kept. {}",
                capitalized(&named),
                google_message(&error)
            )))
        }
        Err(error) => {
            return Err(explain(
                error,
                &call.what,
                if is_global {
                    GLOBAL_ADDRESS_DELETE
                } else {
                    ADDRESS_DELETE
                },
            ))
        }
    }
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Released {named}: it goes back to Google Cloud and cannot be had again."),
    ))
}

async fn delete_image(
    clouds: &Clouds,
    call: &GcpCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let path = call.path_of(&["global", "images", &run.target.id]);
    match request(clouds, call, Method::GET, &path, None, "image request").await {
        Ok(_) => {}
        Err(error) if error.status == Some(404) => {
            return Ok(StepOutcome::done(
                run.progress,
                false,
                format!(
                    "{} was already deleted; nothing changed.",
                    capitalized(&call.what)
                ),
            ))
        }
        Err(error) => return Err(explain(error, &call.what, IMAGE_GET)),
    }
    request(clouds, call, Method::DELETE, &path, None, "image delete")
        .await
        .map_err(|error| explain(error, &call.what, IMAGE_DELETE))?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Deleted {}.", call.what),
    ))
}

fn expect_type(call: &GcpCall, run: &Run<'_>, target_type: &str) -> Result<(), CloudError> {
    if run.target.target_type == target_type {
        return Ok(());
    }
    Err(CloudError::settings(format!(
        "OneUptime does not make a change of this kind to {}: {}.",
        call.what, run.kind
    )))
}

/// Makes one step of a change in Google Cloud.
pub async fn apply(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    match run.kind {
        STOP_INSTANCE => {
            let call = open(clouds, settings, run).await?;
            expect_type(&call, run, TYPE_INSTANCE)?;
            stop_instance(clouds, &call, run).await
        }
        DELETE_VOLUME => {
            let call = open(clouds, settings, run).await?;
            expect_type(&call, run, TYPE_VOLUME)?;
            delete_disk(clouds, &call, run).await
        }
        RELEASE_ADDRESS => {
            let call = open(clouds, settings, run).await?;
            expect_type(&call, run, TYPE_ADDRESS)?;
            release_address(clouds, &call, run).await
        }
        DELETE_IMAGE => {
            let call = open(clouds, settings, run).await?;
            expect_type(&call, run, TYPE_IMAGE)?;
            delete_image(clouds, &call, run).await
        }
        RESIZE_INSTANCE => {
            let to = needs(run.to, "which machine type to resize to")?;
            let call = open(clouds, settings, run).await?;
            expect_type(&call, run, TYPE_INSTANCE)?;
            resize_instance(clouds, &call, run, to).await
        }
        other => Err(not_made(PROVIDER_TITLE, other)),
    }
}

/// Takes one step of a change back in Google Cloud: starts an instance that was stopped,
/// sizes back one that was resized, makes a deleted disk again from its final snapshot.
/// What cannot be undone says why. Its steps are its own (`run.progress`); what the change
/// did is `run.applied`.
pub async fn undo(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    match run.kind {
        STOP_INSTANCE => {
            let call = open(clouds, settings, run).await?;
            expect_type(&call, run, TYPE_INSTANCE)?;
            start_instance(clouds, &call, run).await
        }
        DELETE_VOLUME => {
            let call = open(clouds, settings, run).await?;
            restore_disk(clouds, &call, run).await
        }
        RESIZE_INSTANCE => {
            let previous = needs(
                Some(kept_text(run.applied, "previous")),
                "what the instance's machine type was",
            )?;
            let call = open(clouds, settings, run).await?;
            resize_instance(clouds, &call, run, previous).await
        }
        RELEASE_ADDRESS | DELETE_IMAGE => Err(CloudError::settings(CANNOT_BE_UNDONE)),
        other => Err(not_made(PROVIDER_TITLE, other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_names_the_permission_google_names() {
        let error = CloudError::from_status(
            String::new(),
            403,
            r#"{"error":{"message":"Required 'compute.instances.start' permission for 'projects/p/zones/z/instances/i'"}}"#.to_string(),
        );
        let explained = explain(error, "instance i", INSTANCE_GET);
        assert!(explained
            .message
            .starts_with("Google Cloud refused compute.instances.start on instance i"));
    }

    #[test]
    fn a_refused_resize_names_the_setting_that_grants_it() {
        let error = CloudError::from_status(
            String::new(),
            403,
            r#"{"error":{"message":"Required 'compute.instances.setMachineType' permission for 'projects/p/zones/z/instances/i'"}}"#.to_string(),
        );
        assert_eq!(
            explain(error, "instance i", INSTANCE_STOP).message,
            "Google Cloud refused compute.instances.setMachineType on instance i: the service account may not do it. Set the connection's Savings actions to \"Stop, start, clean up and resize\", and run its setup command again."
        );
        assert_eq!(
            named_permission("Required 'compute.secrets.read' permission"),
            None
        );
        assert_eq!(
            named_permission("Required 'compute.disks.delete' for x"),
            None
        );
    }

    #[test]
    fn labels_and_answers_are_read_as_google_writes_them() {
        assert_eq!(
            label_value_of("0F8A1B2C-3d4e-5f60-7182-93a4b5c6d7e8"),
            "0f8a1b2c-3d4e-5f60-7182-93a4b5c6d7e8"
        );
        assert_eq!(label_value_of("a b..c_d"), "a-b-c_d");
        assert_eq!(label_value_of(&"x".repeat(80)).len(), 63);
        assert_eq!(
            last_part_of("https://x/zones/z/machineTypes/e2-small"),
            "e2-small"
        );
        let answer =
            |status: u16, body: &str| CloudError::from_status("", status, body.to_string());
        assert!(is_already_there(&answer(
            409,
            r#"{"error":{"message":"The resource 'x' already exists","errors":[{"reason":"alreadyExists"}]}}"#
        )));
        assert!(is_in_use(&answer(
            400,
            r#"{"error":{"message":"The disk resource 'd' is already being used by 'i'","errors":[{"reason":"resourceInUseByAnotherResource"}]}}"#
        )));
        assert!(!is_in_use(&answer(
            409,
            r#"{"error":{"message":"in use"}}"#
        )));
    }

    #[test]
    fn path_parts_are_encoded_as_encode_uri_component_does() {
        assert_eq!(
            utf8_percent_encode("a b/c(d)", COMPONENT).to_string(),
            "a%20b%2Fc(d)"
        );
    }
}
