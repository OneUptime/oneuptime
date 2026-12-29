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
    answer_to, capitalized, final_snapshot_name, format_http_error, js_number, js_string,
    json_answer, kept_text, number_json, plain_http_error_detail, raw_answer_to, scrub, split_list,
    text_at, Answer, CloudError, ConnectionSettings, FailureKind, RawAnswer, StepOutcome,
    ACTION_TAG_KEY, MAX_WAITS,
};
use super::clouds::{needs, not_made, Clouds, Run, CANNOT_BE_UNDONE};
use super::plan::{DELETE_IMAGE, DELETE_VOLUME, RELEASE_ADDRESS, RESIZE_INSTANCE, STOP_INSTANCE};
use super::resize::{
    begin_rollback, is_gcp_no_capacity, is_retryable_after_stop, left_stopped_error,
    restarted_error, rollback_waiting, rollback_waits_of, waits_of, MAX_ROLLBACK_WAITS,
};
use super::starts::{is_gone, was_started, with_started};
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

/// An instance that is up.
const RUNNING: &str = "RUNNING";
/// Up, or on its way up: a stop is what makes it down.
const UP_STATES: [&str; 3] = [RUNNING, "PROVISIONING", "STAGING"];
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
    let request = clouds
        .http
        .post(clouds.endpoints.gcp_token(&key.token_uri))
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(form);
    let Answer {
        status, text: body, ..
    } = answer_to(request)
        .await
        .map_err(|e| CloudError::unreachable(PROVIDER_TITLE, "token request", &e))?;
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
        let answer = match answer_to(req).await {
            Ok(answer) => answer,
            Err(error) => {
                if safe_to_repeat && attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(provider_title, step, &error));
            }
        };
        let Answer { status, text, .. } = answer;
        if (200..300).contains(&status) {
            return json_answer(provider_title, step, text.as_bytes());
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
            .unwrap_or_else(|| plain_http_error_detail(&text));
        return Err(CloudError::from_status(
            scrub(
                &format_http_error(provider_title, step, status, &detail),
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
    loop {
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
        let answer = match raw_answer_to(builder, max_body_bytes).await {
            Ok(answer) => answer,
            Err(error) => {
                if safe_to_repeat && attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
            }
        };
        let RawAnswer {
            status,
            headers,
            bytes,
        } = answer;
        if (200..300).contains(&status) {
            return Ok(bytes);
        }
        let retry_after = headers
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(std::time::Duration::from_secs);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let throttled = status == 429;
        let transient = matches!(status, 500 | 502 | 503 | 504 | 529);
        if (throttled || (transient && safe_to_repeat)) && attempt < clouds.attempts {
            clouds.pause_as_asked(attempt, retry_after).await;
            continue;
        }
        let error = CloudError::from_status(String::new(), status, scrub(&text, &[token]));
        let message = google_message(&error);
        let detail = if message.is_empty() {
            plain_http_error_detail(&text)
        } else {
            message
        };
        let failed = CloudError {
            message: scrub(
                &format_http_error(PROVIDER_TITLE, step, status, &detail),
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
    json_answer(PROVIDER_TITLE, step, &bytes)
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
        let answer = match answer_to(builder).await {
            Ok(answer) => answer,
            Err(error) => {
                if attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
            }
        };
        let Answer { status, text, .. } = answer;
        if (200..300).contains(&status) {
            return json_answer(PROVIDER_TITLE, step, text.as_bytes());
        }
        if matches!(status, 429 | 500 | 502 | 503 | 504) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        let mut error =
            CloudError::from_status(String::new(), status, scrub(&text, &[&call.token]));
        let (message, reason) = google_error_of(&error);
        // Google answers these with 403 too: no role is missing.
        match reason.as_str() {
            "rateLimitExceeded" | "userRateLimitExceeded" => error.kind = FailureKind::RateLimited,
            "quotaExceeded" => error.kind = FailureKind::Other,
            _ => {}
        }
        let detail = if message.is_empty() {
            plain_http_error_detail(&text)
        } else {
            message
        };
        return Err(CloudError {
            message: scrub(
                &format_http_error(PROVIDER_TITLE, step, status, &detail),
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
    CloudError::gone(format!(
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

/// A start, done once the instance runs: Google takes the start first and looks for room for
/// the instance after that.
async fn start_instance(
    clouds: &Clouds,
    call: &GcpCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let Some(instance) = read_instance(clouds, call, run).await? else {
        return Err(instance_gone(call));
    };
    let status = instance.status;
    let was_started = was_started(run.progress);
    let started = || format!("Started {} again.", call.what);
    if status == RUNNING {
        return Ok(StepOutcome::done(
            run.progress,
            was_started,
            if was_started {
                started()
            } else {
                format!(
                    "{} was already running; nothing changed.",
                    capitalized(&call.what)
                )
            },
        ));
    }
    if UP_STATES.contains(&status.as_str()) {
        return Ok(StepOutcome::waiting(
            run.progress,
            format!("Waiting for {} to start.", call.what),
        ));
    }
    if was_started {
        return Err(CloudError::not_now(format!(
            "Google Cloud took the start of {}, but it does not run: its zone may have no room for it just now.",
            call.what
        )));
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
    let progress = with_started(run.progress);
    let runs = matches!(
        read_instance(clouds, call, run).await,
        Ok(Some(instance)) if instance.status == RUNNING
    );
    Ok(if runs {
        StepOutcome::done(&progress, true, started())
    } else {
        StepOutcome::waiting(&progress, format!("Waiting for {} to start.", call.what))
    })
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
                let instance = match read_instance(clouds, call, run).await {
                    Ok(Some(instance)) => instance,
                    Ok(None) => return Err(instance_gone(call)),
                    Err(error) if was_running && is_retryable_after_stop(&error) => {
                        if waits_of(&progress) < MAX_WAITS {
                            progress.insert("lastError".into(), json!(error.message));
                            return Ok(StepOutcome::waiting(
                                &progress,
                                format!(
                                    "Waiting to check whether {} has stopped ({}). Trying again in a minute.",
                                    call.what, error.message
                                ),
                            ));
                        }
                        begin_rollback(&mut progress, &error.message);
                        continue;
                    }
                    Err(error) if was_running && !is_gone(&error) => {
                        return Err(left_stopped_error(error, &what));
                    }
                    Err(error) => return Err(error),
                };
                if !DOWN_STATES.contains(&instance.status.as_str()) {
                    if was_running && waits_of(&progress) >= MAX_WAITS {
                        begin_rollback(
                            &mut progress,
                            &format!("{what} did not stop within an hour."),
                        );
                        continue;
                    }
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
                    if was_running && is_retryable_after_stop(&error) {
                        if waits_of(&progress) < MAX_WAITS {
                            progress.insert("lastError".into(), json!(error.message));
                            return Ok(StepOutcome::waiting(
                                &progress,
                                format!(
                                    "Waiting to resize {} to {to} ({}). Trying again in a minute.",
                                    call.what, error.message
                                ),
                            ));
                        }
                        begin_rollback(&mut progress, &error.message);
                        continue;
                    }
                    let failure =
                        if error.kind != FailureKind::Permission && error.status == Some(400) {
                            CloudError::settings(format!(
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
                            ))
                        } else {
                            explain(error, &call.what, INSTANCE_SET_MACHINE_TYPE)
                        };
                    // Never leave a running instance stopped because its resize failed.
                    if was_running {
                        match instance_action(clouds, call, run, false).await {
                            Ok(()) => {
                                if failure.message.contains("and started again") {
                                    return Err(failure);
                                }
                                let kept = if previous.is_empty() {
                                    "the size it was".to_string()
                                } else {
                                    format!("a {previous}")
                                };
                                return Err(CloudError {
                                    message: format!(
                                        "{} {what} was left {kept} and started again.",
                                        failure.message
                                    ),
                                    ..failure
                                });
                            }
                            Err(start_err)
                                if is_retryable_after_stop(&start_err)
                                    || is_gcp_no_capacity(&start_err) =>
                            {
                                begin_rollback(&mut progress, &failure.message);
                                return Ok(rollback_waiting(
                                    &progress,
                                    format!(
                                        "Could not resize {} to {to}; trying again in a minute to start it again ({}).",
                                        call.what, start_err.message
                                    ),
                                ));
                            }
                            Err(start_err) => {
                                return Err(left_stopped_error(
                                    CloudError {
                                        message: format!(
                                            "{} Could not start {} again: {}",
                                            failure.message, call.what, start_err.message
                                        ),
                                        ..start_err
                                    },
                                    &what,
                                ));
                            }
                        }
                    }
                    return Err(failure);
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
                let instance = match read_instance(clouds, call, run).await {
                    Ok(Some(instance)) => instance,
                    Ok(None) => return Err(instance_gone(call)),
                    Err(error)
                        if is_retryable_after_stop(&error) && waits_of(&progress) < MAX_WAITS =>
                    {
                        progress.insert("lastError".into(), json!(error.message));
                        return Ok(StepOutcome::waiting(
                            &progress,
                            format!(
                                "Waiting to check {} before starting it ({}). Trying again in a minute.",
                                call.what, error.message
                            ),
                        ));
                    }
                    Err(error) => {
                        begin_rollback(&mut progress, &error.message);
                        continue;
                    }
                };
                // The machine type is set by an operation of Google's own: started once it has.
                if instance.machine_type != to {
                    if waits_of(&progress) >= MAX_WAITS {
                        begin_rollback(
                            &mut progress,
                            &format!(
                                "Google Cloud did not finish changing {} to {to} within an hour.",
                                call.what
                            ),
                        );
                        continue;
                    }
                    return Ok(StepOutcome::waiting(
                        &progress,
                        format!("Waiting for Google Cloud to resize {} to {to}.", call.what),
                    ));
                }
                match instance_action(clouds, call, run, false).await {
                    Ok(()) => {
                        return Ok(StepOutcome::done(
                            &progress,
                            true,
                            format!(
                                "Resized {} from {previous} to {to}, and started it again.",
                                call.what
                            ),
                        ));
                    }
                    Err(error)
                        if (is_retryable_after_stop(&error) || is_gcp_no_capacity(&error))
                            && waits_of(&progress) < MAX_WAITS =>
                    {
                        progress.insert("lastError".into(), json!(error.message));
                        return Ok(StepOutcome::waiting(
                            &progress,
                            format!(
                                "Waiting to start {} as {to} ({}). Trying again in a minute.",
                                call.what, error.message
                            ),
                        ));
                    }
                    Err(error) => {
                        begin_rollback(&mut progress, &error.message);
                    }
                }
            }
            "rollback" => {
                return rollback_gcp_instance(clouds, call, run, to, &previous, &progress).await;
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

/// Restores a stopped Compute Engine instance to its previous machine type and starts it again
/// when a resize cannot complete (`#21769`). Retries transient errors up to [`MAX_ROLLBACK_WAITS`].
async fn rollback_gcp_instance(
    clouds: &Clouds,
    call: &GcpCall,
    run: &Run<'_>,
    to: &str,
    previous: &str,
    progress: &Map<String, Value>,
) -> Result<StepOutcome, CloudError> {
    let what = capitalized(&call.what);
    let reason = match kept_text(progress, "rollbackReason") {
        "" => "The resize could not finish.".to_string(),
        text => text.to_string(),
    };
    let rb_waits = rollback_waits_of(progress);
    let mut progress = progress.clone();
    let instance = match read_instance(clouds, call, run).await {
        Ok(Some(instance)) => instance,
        Ok(None) => return Err(instance_gone(call)),
        Err(err) if is_retryable_after_stop(&err) && rb_waits < MAX_ROLLBACK_WAITS => {
            return Ok(rollback_waiting(
                &progress,
                format!(
                    "Waiting to check {} to start it again ({}).",
                    call.what, err.message
                ),
            ));
        }
        Err(err) => {
            return Err(left_stopped_error(
                CloudError {
                    message: format!(
                        "{reason} Could not check {} to start it again: {}",
                        call.what, err.message
                    ),
                    ..err
                },
                &what,
            ));
        }
    };
    if UP_STATES.contains(&instance.status.as_str()) {
        if instance.machine_type == to {
            return Ok(StepOutcome::done(
                &progress,
                true,
                format!(
                    "Resized {} from {previous} to {to}, and started it again.",
                    call.what
                ),
            ));
        }
        return Err(restarted_error(
            "Google Cloud",
            &call.what,
            to,
            previous,
            &reason,
        ));
    }
    if instance.status == "STOPPING" {
        if rb_waits < MAX_ROLLBACK_WAITS {
            return Ok(rollback_waiting(
                &progress,
                format!(
                    "Waiting for {} to stop before starting it again.",
                    call.what
                ),
            ));
        }
        return Err(left_stopped_error(CloudError::settings(reason), &what));
    }
    if !previous.is_empty() && instance.machine_type != previous {
        if kept_text(&progress, "rollbackRestoring") != previous {
            let path = call.placed(&["instances", &run.target.id, "setMachineType"]);
            let restored = request(
                clouds,
                call,
                Method::POST,
                &path,
                Some(&json!({
                    "machineType": format!("zones/{}/machineTypes/{previous}", run.target.location)
                })),
                "instance machine type restore",
            )
            .await;
            if let Err(err) = restored {
                if is_retryable_after_stop(&err) && rb_waits < MAX_ROLLBACK_WAITS {
                    return Ok(rollback_waiting(
                        &progress,
                        format!(
                            "Waiting to restore {} to {previous} ({}).",
                            call.what, err.message
                        ),
                    ));
                }
                let explained = explain(err, &call.what, INSTANCE_SET_MACHINE_TYPE);
                return Err(left_stopped_error(
                    CloudError {
                        message: format!(
                            "{reason} Could not restore {} to {previous}: {}",
                            call.what, explained.message
                        ),
                        ..explained
                    },
                    &what,
                ));
            }
            progress.insert("rollbackRestoring".into(), json!(previous));
            let ready = matches!(
                read_instance(clouds, call, run).await,
                Ok(Some(updated)) if updated.machine_type == previous
            );
            if !ready {
                if rb_waits < MAX_ROLLBACK_WAITS {
                    return Ok(rollback_waiting(
                        &progress,
                        format!(
                            "Waiting for Google Cloud to restore {} to {previous}.",
                            call.what
                        ),
                    ));
                }
                return Err(left_stopped_error(CloudError::settings(reason), &what));
            }
        } else if rb_waits < MAX_ROLLBACK_WAITS {
            return Ok(rollback_waiting(
                &progress,
                format!(
                    "Waiting for Google Cloud to restore {} to {previous}.",
                    call.what
                ),
            ));
        } else {
            return Err(left_stopped_error(CloudError::settings(reason), &what));
        }
    }
    match instance_action(clouds, call, run, false).await {
        Ok(()) => Err(restarted_error(
            "Google Cloud",
            &call.what,
            to,
            previous,
            &reason,
        )),
        Err(err)
            if (is_retryable_after_stop(&err) || is_gcp_no_capacity(&err))
                && rb_waits < MAX_ROLLBACK_WAITS =>
        {
            Ok(rollback_waiting(
                &progress,
                format!(
                    "Waiting to start {} again as {} ({}).",
                    call.what,
                    if previous.is_empty() {
                        "its previous size"
                    } else {
                        previous
                    },
                    err.message
                ),
            ))
        }
        Err(err) => Err(left_stopped_error(
            CloudError {
                message: format!(
                    "{reason} Could not start {} again: {}",
                    call.what, err.message
                ),
                ..err
            },
            &what,
        )),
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
    use crate::cloud_savings::aws::AwsKeys;
    use crate::cloud_savings::target::Target;
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::any;
    use axum::Router;
    use base64::Engine as _;
    use parking_lot::Mutex;
    use std::collections::VecDeque;
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    type AnyResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    type MockResponse = (StatusCode, Vec<(&'static str, &'static str)>, String);

    #[derive(Default)]
    struct GcpMock {
        responses: Mutex<VecDeque<MockResponse>>,
    }

    impl GcpMock {
        fn push(&self, status: StatusCode, hdrs: Vec<(&'static str, &'static str)>, body: &str) {
            self.responses
                .lock()
                .push_back((status, hdrs, body.to_string()));
        }
    }

    async fn start_gcp_mock(
        mock: Arc<GcpMock>,
    ) -> AnyResult<(String, tokio::task::JoinHandle<()>)> {
        let app = Router::new()
            .fallback(any(|State(m): State<Arc<GcpMock>>| async move {
                let (status, hdrs, body) = m.responses.lock().pop_front().unwrap_or((
                    StatusCode::OK,
                    Vec::new(),
                    "{}".to_string(),
                ));
                let mut hmap = HeaderMap::new();
                for (k, v) in hdrs {
                    if let (Ok(hn), Ok(hv)) = (
                        axum::http::header::HeaderName::from_bytes(k.as_bytes()),
                        axum::http::HeaderValue::from_str(v),
                    ) {
                        hmap.insert(hn, hv);
                    }
                }
                (status, hmap, body).into_response()
            }))
            .with_state(mock);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok((format!("http://{addr}"), handle))
    }

    fn make_sa_json() -> AnyResult<String> {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let der: Pkcs8V1Der<'static> = key.as_der()?;
        let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            body.as_bytes()
                .chunks(64)
                .map(|c| String::from_utf8_lossy(c).to_string())
                .collect::<Vec<_>>()
                .join("\n")
        );
        Ok(json!({
            "type": "service_account",
            "project_id": "gcp-proj-1",
            "client_email": "sa@gcp-proj-1.iam.gserviceaccount.com",
            "private_key": pem,
            "token_uri": "https://oauth2.googleapis.com/token"
        })
        .to_string())
    }

    fn gcp_settings(sa_json: String) -> ConnectionSettings {
        ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "gcp".to_string(),
            config: serde_json::Map::from_iter([("projectIds".to_string(), json!("gcp-proj-1"))]),
            secrets: serde_json::Map::from_iter([(
                "serviceAccountJson".to_string(),
                json!(sa_json),
            )]),
        }
    }

    fn gcp_target(target_type: &str, id: &str, location: &str, scope: &str) -> Target {
        Target {
            provider: "gcp".to_string(),
            target_type: target_type.to_string(),
            id: id.to_string(),
            location: location.to_string(),
            account: "gcp-proj-1".to_string(),
            resource_group: None,
            arm_id: None,
            gcp_scope: Some(scope.to_string()),
        }
    }

    #[tokio::test]
    async fn gcp_key_auth_http_projects_and_savings_actions_cover_full_lifecycle() -> AnyResult {
        // 1. read_key validation errors & service_account_email
        let empty_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "gcp".to_string(),
            config: serde_json::Map::new(),
            secrets: serde_json::Map::new(),
        };
        assert!(read_key(&empty_settings).is_err());
        let mut bad_json = empty_settings.clone();
        bad_json
            .secrets
            .insert("serviceAccountKey".to_string(), json!("{not-json"));
        assert!(read_key(&bad_json).is_err());
        let mut bad_uri = empty_settings.clone();
        bad_uri.secrets.insert(
            "serviceAccountJson".to_string(),
            json!(
                r#"{"client_email":"a@b","private_key":"k","token_uri":"https://evil.example/tok"}"#
            ),
        );
        assert!(read_key(&bad_uri).is_err());

        let sa_json = make_sa_json()?;
        let settings = gcp_settings(sa_json);
        assert_eq!(
            service_account_email(&settings).map_err(|e| e.message)?,
            "sa@gcp-proj-1.iam.gserviceaccount.com"
        );

        let mock = Arc::new(GcpMock::default());
        let (base, srv) = start_gcp_mock(mock.clone()).await?;
        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIA".to_string(),
                secret_access_key: "sec".to_string(),
                session_token: None,
            },
        )
        .map_err(|e| e.to_string())?;

        // 2. sign_in_with_scope + classify_gcp_error + send_gcp_http (streaming + 429 retry + disabled API hint) + search_gcp_projects (2 pages)
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"access_token":"gcp-tok-1","expires_in":3600}"#,
        );
        let key = read_key(&settings).map_err(|e| e.message)?;
        let tok = sign_in_with_scope(&clouds, &settings, &key, COMPUTE_SCOPE)
            .await
            .map_err(|e| e.message)?;
        assert_eq!(tok, "gcp-tok-1");
        // Cached
        assert_eq!(
            sign_in_with_scope(&clouds, &settings, &key, COMPUTE_SCOPE)
                .await
                .map_err(|e| e.message)?,
            "gcp-tok-1"
        );

        mock.push(
            StatusCode::TOO_MANY_REQUESTS,
            vec![("retry-after", "0")],
            r#"{"error":{"message":"quota exceeded"}}"#,
        );
        mock.push(StatusCode::OK, vec![], "abcdef123456");
        let capped = send_gcp_http(
            &clouds,
            &tok,
            Method::GET,
            &format!("{base}/gcp/obj"),
            &[("x-test", "1")],
            None,
            "read obj",
            "storage.googleapis.com",
            Some(6),
            true,
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(capped, b"abcdef");

        mock.push(
            StatusCode::FORBIDDEN,
            vec![],
            r#"{"error":{"message":"Compute Engine API has not been used in project gcp-proj-1 or it is disabled."}}"#,
        );
        let disabled_err = send_gcp_json(
            &clouds,
            &tok,
            Method::GET,
            &format!("{base}/gcp/disabled"),
            None,
            "check api",
            "compute.googleapis.com",
            true,
        )
        .await;
        assert!(matches!(
            disabled_err,
            Err(CloudError {
                kind: FailureKind::Settings,
                ref message,
                ..
            }) if message.contains("gcloud services enable compute.googleapis.com")
        ));

        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"projects":[{"projectId":"p1","displayName":"One"}],"nextPageToken":"pg2"}"#,
        );
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"projects":[{"projectId":"p2","displayName":"Two"}]}"#,
        );
        let projs = search_gcp_projects(&clouds, &tok)
            .await
            .map_err(|e| e.message)?;
        assert_eq!(projs.len(), 2);

        // 3. apply + undo across StopInstance, ResizeInstance, DeleteVolume (zonal + regional), ReleaseAddress (regional + global), DeleteImage
        let empty = serde_json::Map::new();
        let t_inst = gcp_target(TYPE_INSTANCE, "web-1", "us-central1-a", "zone");
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"status":"RUNNING","machineType":"zones/us-central1-a/machineTypes/e2-standard-4"}"#,
        );
        mock.push(StatusCode::OK, vec![], r#"{"status":"RUNNING"}"#);
        let run_stop = Run {
            action_id: "gcp-act-1",
            kind: STOP_INSTANCE,
            target: &t_inst,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        let stopped = apply(&clouds, &settings, &run_stop)
            .await
            .map_err(|e| e.message)?;
        assert!(stopped.done && stopped.changed);

        // Undo StopInstance -> instances.start
        mock.push(StatusCode::OK, vec![], r#"{"status":"TERMINATED"}"#);
        mock.push(StatusCode::OK, vec![], r#"{"status":"RUNNING"}"#);
        mock.push(StatusCode::OK, vec![], r#"{"status":"RUNNING"}"#);
        let started = undo(&clouds, &settings, &run_stop)
            .await
            .map_err(|e| e.message)?;
        assert!(started.done && started.changed);

        // ResizeInstance on a TERMINATED instance -> setMachineType directly -> done!
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"status":"TERMINATED","machineType":"zones/us-central1-a/machineTypes/e2-standard-4"}"#,
        );
        mock.push(StatusCode::OK, vec![], r#"{"status":"DONE"}"#);
        let run_resize = Run {
            action_id: "gcp-act-2",
            kind: RESIZE_INSTANCE,
            target: &t_inst,
            to: Some("e2-medium"),
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        let resized = apply(&clouds, &settings, &run_resize)
            .await
            .map_err(|e| e.message)?;
        assert!(resized.done && resized.changed);

        // DeleteVolume (unattached zonal disk without snapshot)
        let t_disk = gcp_target(TYPE_VOLUME, "data-old", "us-central1-a", "zone");
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"name":"data-old","sizeGb":"100","type":"zones/us-central1-a/diskTypes/pd-standard","status":"READY"}"#,
        );
        mock.push(StatusCode::OK, vec![], r#"{"status":"DONE"}"#);
        let run_disk = Run {
            action_id: "gcp-act-3",
            kind: DELETE_VOLUME,
            target: &t_disk,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings, &run_disk).await.is_ok());

        // ReleaseAddress (global address) + DeleteImage + CANNOT_BE_UNDONE
        let t_gaddr = gcp_target(TYPE_ADDRESS, "global-ip-1", "global", "global");
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"name":"global-ip-1","status":"RESERVED","address":"34.10.20.30"}"#,
        );
        mock.push(StatusCode::OK, vec![], r#"{"status":"DONE"}"#);
        let run_gaddr = Run {
            action_id: "gcp-act-4",
            kind: RELEASE_ADDRESS,
            target: &t_gaddr,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings, &run_gaddr).await.is_ok());
        assert!(undo(&clouds, &settings, &run_gaddr).await.is_err());

        let t_img = gcp_target(TYPE_IMAGE, "old-image-1", "global", "global");
        mock.push(StatusCode::OK, vec![], r#"{"name":"old-image-1"}"#);
        mock.push(StatusCode::OK, vec![], r#"{"status":"DONE"}"#);
        let run_img = Run {
            action_id: "gcp-act-5",
            kind: DELETE_IMAGE,
            target: &t_img,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings, &run_img).await.is_ok());
        assert!(undo(&clouds, &settings, &run_img).await.is_err());

        // Unsupported kind -> not_made
        let run_bad = Run {
            action_id: "gcp-act-6",
            kind: "UnsupportedGcp",
            target: &t_inst,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings, &run_bad).await.is_err());
        assert!(undo(&clouds, &settings, &run_bad).await.is_err());

        // 7. request_json (GET + 429 retry + POST + 403 error)
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"access_token":"tok-platform","expires_in":3600}"#,
        );
        mock.push(
            StatusCode::TOO_MANY_REQUESTS,
            vec![],
            r#"{"error":{"message":"slow"}}"#,
        );
        mock.push(StatusCode::OK, vec![], r#"{"ok":true}"#);
        let rj = request_json(
            &clouds,
            &settings,
            Method::GET,
            &format!("{base}/gcp/test-json"),
            None,
            "test json",
            "GCP",
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(rj["ok"], true);
        mock.push(
            StatusCode::FORBIDDEN,
            vec![],
            r#"{"error":{"message":"forbidden"}}"#,
        );
        assert!(request_json(
            &clouds,
            &settings,
            Method::POST,
            &format!("{base}/gcp/test-json"),
            Some(&json!({"a":1})),
            "test post",
            "GCP",
        )
        .await
        .is_err());

        // 8. open() validation refusals: wrong project, wrong provider
        let other_proj_t = Target {
            account: "other-proj".to_string(),
            ..t_inst.clone()
        };
        let run_other_proj = Run {
            action_id: "gcp-err-1",
            kind: STOP_INSTANCE,
            target: &other_proj_t,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings, &run_other_proj).await.is_err());

        // 9. StopInstance / StartInstance edge states (already stopped, non-running, STOPPING wait, 404 gone)
        mock.push(StatusCode::OK, vec![], r#"{"status":"TERMINATED","machineType":"zones/us-central1-a/machineTypes/e2-standard-4"}"#);
        let run_stop = Run {
            action_id: "gcp-stop-2",
            kind: STOP_INSTANCE,
            target: &t_inst,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        let already_stopped = apply(&clouds, &settings, &run_stop)
            .await
            .map_err(|e| e.message)?;
        assert!(already_stopped.done && !already_stopped.changed);
        mock.push(
            StatusCode::NOT_FOUND,
            vec![],
            r#"{"error":{"message":"not found"}}"#,
        );
        assert!(apply(&clouds, &settings, &run_stop).await.is_err());
        mock.push(StatusCode::OK, vec![], r#"{"status":"REPAIRING"}"#);
        assert!(apply(&clouds, &settings, &run_stop).await.is_err());

        // StartInstance (via undo of StopInstance): RUNNING -> done(false), STOPPING -> waiting, REPAIRING -> err
        mock.push(StatusCode::OK, vec![], r#"{"status":"RUNNING"}"#);
        let already_up = undo(&clouds, &settings, &run_stop)
            .await
            .map_err(|e| e.message)?;
        assert!(already_up.done && !already_up.changed);
        mock.push(StatusCode::OK, vec![], r#"{"status":"STOPPING"}"#);
        let wait_stop = undo(&clouds, &settings, &run_stop)
            .await
            .map_err(|e| e.message)?;
        assert!(!wait_stop.done);
        mock.push(StatusCode::OK, vec![], r#"{"status":"REPAIRING"}"#);
        assert!(undo(&clouds, &settings, &run_stop).await.is_err());
        // A start under way, one that ran, one that its zone had no room for, and one that Google
        // answers later.
        mock.push(StatusCode::OK, vec![], r#"{"status":"TERMINATED"}"#);
        mock.push(StatusCode::OK, vec![], r#"{"name":"op-start"}"#);
        mock.push(StatusCode::OK, vec![], r#"{"status":"STAGING"}"#);
        let starting = undo(&clouds, &settings, &run_stop)
            .await
            .map_err(|e| e.message)?;
        assert!(!starting.done);
        let run_started = Run {
            progress: &starting.progress,
            ..run_stop
        };
        mock.push(StatusCode::OK, vec![], r#"{"status":"RUNNING"}"#);
        let runs = undo(&clouds, &settings, &run_started)
            .await
            .map_err(|e| e.message)?;
        assert!(runs.done && runs.changed);
        mock.push(StatusCode::OK, vec![], r#"{"status":"TERMINATED"}"#);
        let no_room = undo(&clouds, &settings, &run_started).await;
        assert!(matches!(
            no_room,
            Err(CloudError { kind: FailureKind::Unavailable, ref message, .. })
                if message.contains("but it does not run")
        ));
        mock.push(StatusCode::OK, vec![], r#"{"status":"TERMINATED"}"#);
        mock.push(
            StatusCode::FORBIDDEN,
            vec![],
            r#"{"error":{"message":"Rate Limit Exceeded","errors":[{"reason":"rateLimitExceeded"}]}}"#,
        );
        let asked_too_often = undo(&clouds, &settings, &run_stop).await;
        assert!(matches!(
            asked_too_often,
            Err(CloudError { kind: FailureKind::RateLimited, ref message, .. })
                if message.contains("Rate Limit Exceeded")
        ));

        // 10. Multi-step ResizeInstance: running -> stop (waiting) -> wait-stopped (still stopping) -> modify -> start-again (waiting) -> start (done) + 400 rollback!
        mock.push(StatusCode::OK, vec![], r#"{"status":"RUNNING","machineType":"zones/us-central1-a/machineTypes/e2-standard-4"}"#);
        mock.push(StatusCode::OK, vec![], r#"{"name":"op-stop"}"#);
        let run_res = Run {
            action_id: "gcp-res-1",
            kind: RESIZE_INSTANCE,
            target: &t_inst,
            to: Some("e2-medium"),
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        let rs1 = apply(&clouds, &settings, &run_res)
            .await
            .map_err(|e| e.message)?;
        assert!(!rs1.done);
        // wait-stopped: still STOPPING -> waiting
        mock.push(StatusCode::OK, vec![], r#"{"status":"STOPPING"}"#);
        let rs2 = apply(
            &clouds,
            &settings,
            &Run {
                progress: &rs1.progress,
                ..run_res
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(!rs2.done);
        // wait-stopped: TERMINATED -> modify -> start-again (old type -> waiting)
        mock.push(StatusCode::OK, vec![], r#"{"status":"TERMINATED"}"#);
        mock.push(StatusCode::OK, vec![], r#"{"name":"op-set"}"#);
        mock.push(StatusCode::OK, vec![], r#"{"status":"TERMINATED","machineType":"zones/us-central1-a/machineTypes/e2-standard-4"}"#);
        let rs3 = apply(
            &clouds,
            &settings,
            &Run {
                progress: &rs2.progress,
                ..run_res
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(!rs3.done);
        // start-again: new type -> start -> done!
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"status":"TERMINATED","machineType":"zones/us-central1-a/machineTypes/e2-medium"}"#,
        );
        mock.push(StatusCode::OK, vec![], r#"{"name":"op-start"}"#);
        let rs4 = apply(
            &clouds,
            &settings,
            &Run {
                progress: &rs3.progress,
                ..run_res
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(rs4.done && rs4.changed);

        // ResizeInstance 400 error on modify rolls back by restarting the stopped VM
        mock.push(StatusCode::OK, vec![], r#"{"status":"TERMINATED"}"#);
        mock.push(
            StatusCode::BAD_REQUEST,
            vec![],
            r#"{"error":{"message":"invalid machine type"}}"#,
        );
        mock.push(StatusCode::OK, vec![], r#"{"name":"op-rollback-start"}"#);
        assert!(apply(
            &clouds,
            &settings,
            &Run {
                progress: &rs2.progress,
                ..run_res
            }
        )
        .await
        .is_err());

        // 11. DeleteVolume with final_snapshot=true: attached err, snapshot -> wait-snapshot 404 -> READY -> delete -> undo restore_disk (+ already exists + idempotency + no-snapshot refusal)
        let t_disk = gcp_target(TYPE_VOLUME, "old-disk", "us-central1-a", "zone");
        let run_disk_snap = Run {
            action_id: "gcp-disk-1",
            kind: DELETE_VOLUME,
            target: &t_disk,
            to: None,
            final_snapshot: true,
            progress: &empty,
            applied: &empty,
        };
        // Attached disk -> error
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"status":"READY","users":["projects/p/zones/z/instances/i"]}"#,
        );
        assert!(apply(&clouds, &settings, &run_disk_snap).await.is_err());
        // Already 404 -> done(false)
        mock.push(StatusCode::NOT_FOUND, vec![], r#"{}"#);
        let d_gone = apply(&clouds, &settings, &run_disk_snap)
            .await
            .map_err(|e| e.message)?;
        assert!(d_gone.done && !d_gone.changed);
        // Full snapshot -> wait (404/CREATING) -> READY -> DELETE -> restore_disk
        mock.push(StatusCode::OK, vec![], r#"{"status":"READY","sizeGb":"50","type":"zones/us-central1-a/diskTypes/pd-ssd","labels":{"env":"prod"}}"#);
        mock.push(StatusCode::OK, vec![], r#"{"name":"op-snap"}"#);
        let ds1 = apply(&clouds, &settings, &run_disk_snap)
            .await
            .map_err(|e| e.message)?;
        assert!(!ds1.done);
        mock.push(StatusCode::NOT_FOUND, vec![], r#"{}"#);
        let ds2 = apply(
            &clouds,
            &settings,
            &Run {
                progress: &ds1.progress,
                ..run_disk_snap
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(!ds2.done);
        mock.push(StatusCode::OK, vec![], r#"{"status":"READY"}"#);
        mock.push(StatusCode::OK, vec![], r#"{"name":"op-del"}"#);
        let ds3 = apply(
            &clouds,
            &settings,
            &Run {
                progress: &ds2.progress,
                ..run_disk_snap
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(ds3.done && ds3.changed);

        // Undo restore_disk: success, alreadyExists (409), already restoredId, and no-snapshot refusal
        mock.push(StatusCode::OK, vec![], r#"{"name":"op-restore"}"#);
        let restored = undo(
            &clouds,
            &settings,
            &Run {
                applied: &ds3.progress,
                ..run_disk_snap
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(restored.done && restored.changed);
        let idemp = undo(
            &clouds,
            &settings,
            &Run {
                progress: &restored.progress,
                applied: &ds3.progress,
                ..run_disk_snap
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(idemp.done && !idemp.changed);
        mock.push(
            StatusCode::CONFLICT,
            vec![],
            r#"{"error":{"message":"already exists","errors":[{"reason":"alreadyExists"}]}}"#,
        );
        let already_exists = undo(
            &clouds,
            &settings,
            &Run {
                applied: &ds3.progress,
                ..run_disk_snap
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(already_exists.done && !already_exists.changed);
        assert!(undo(&clouds, &settings, &run_disk_snap).await.is_err());

        // 12. ReleaseAddress IN_USE + 404 + DeleteImage 404
        let t_addr = gcp_target(TYPE_ADDRESS, "static-ip", "us-central1", "region");
        let run_addr = Run {
            action_id: "gcp-addr-2",
            kind: RELEASE_ADDRESS,
            target: &t_addr,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        mock.push(StatusCode::OK, vec![], r#"{"status":"IN_USE","address":"34.1.2.3","users":["projects/p/zones/z/instances/vm1"]}"#);
        assert!(apply(&clouds, &settings, &run_addr).await.is_err());
        mock.push(StatusCode::NOT_FOUND, vec![], r#"{}"#);
        let addr_gone = apply(&clouds, &settings, &run_addr)
            .await
            .map_err(|e| e.message)?;
        assert!(addr_gone.done && !addr_gone.changed);
        mock.push(StatusCode::NOT_FOUND, vec![], r#"{}"#);
        let img_gone = apply(&clouds, &settings, &run_img)
            .await
            .map_err(|e| e.message)?;
        assert!(img_gone.done && !img_gone.changed);

        srv.abort();
        Ok(())
    }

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

    #[tokio::test]
    async fn gcp_coverage_push_error_paths_retries_and_resource_edge_cases() -> AnyResult {
        // 1. describe fallback, GcpKey Debug, read_key missing fields & default token_uri
        assert_eq!(describe("gcp_custom", "id-9"), "id-9");
        let sa_json = make_sa_json()?;
        let parsed_sa: Value = serde_json::from_str(&sa_json)?;
        let pem = parsed_sa["private_key"].as_str().unwrap_or_default();
        let mut settings_no_uri = gcp_settings(
            json!({"client_email": "sa@p.iam.gserviceaccount.com", "private_key": pem}).to_string(),
        );
        settings_no_uri.config.clear();
        let key_default_uri = read_key(&settings_no_uri).map_err(|e| e.message)?;
        assert_eq!(
            key_default_uri.token_uri,
            "https://oauth2.googleapis.com/token"
        );
        assert!(format!("{key_default_uri:?}").contains("GcpKey"));

        let missing_fields = gcp_settings(r#"{"client_email":"","private_key":""}"#.to_string());
        assert!(read_key(&missing_fields).is_err());

        // 2. sign_in_with_scope 400/500/empty access_token/unreachable + classify_gcp_error 403
        let mock = Arc::new(GcpMock::default());
        let (base, srv) = start_gcp_mock(mock.clone()).await?;
        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIA".to_string(),
                secret_access_key: "sec".to_string(),
                session_token: None,
            },
        )
        .map_err(|e| e.to_string())?;
        let settings = gcp_settings(sa_json);
        let key = read_key(&settings).map_err(|e| e.message)?;

        mock.push(
            StatusCode::BAD_REQUEST,
            vec![],
            r#"{"error_description":"revoked"}"#,
        );
        let e400 = sign_in_with_scope(&clouds, &settings, &key, COMPUTE_SCOPE).await;
        assert!(e400.is_err());
        mock.push(StatusCode::OK, vec![], r#"{"access_token":""}"#);
        assert!(sign_in_with_scope(&clouds, &settings, &key, COMPUTE_SCOPE)
            .await
            .is_err());

        let dead_clouds = Clouds::local(
            "http://127.0.0.1:1",
            AwsKeys {
                access_key_id: "AKIA".to_string(),
                secret_access_key: "sec".to_string(),
                session_token: None,
            },
        )
        .map_err(|e| e.to_string())?;
        assert!(
            sign_in_with_scope(&dead_clouds, &settings, &key, COMPUTE_SCOPE)
                .await
                .is_err()
        );
        assert!(request_json(
            &dead_clouds,
            &settings,
            Method::GET,
            "http://127.0.0.1:1/x",
            None,
            "read",
            "Google Cloud",
        )
        .await
        .is_err());
        assert!(send_gcp_http(
            &dead_clouds,
            "tok",
            Method::POST,
            "http://127.0.0.1:1/x",
            &[],
            Some(b"payload"),
            "post",
            "compute.googleapis.com",
            None,
            true,
        )
        .await
        .is_err());

        let e403 = classify_gcp_error(
            CloudError::from_status("denied", 403, String::new()),
            "compute",
        );
        assert_eq!(e403.kind, FailureKind::Permission);

        // request_json empty body & non-JSON error body + unreachable after cached cloud-platform token
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"access_token":"gcp-cp-tok","expires_in":3600}"#,
        );
        mock.push(StatusCode::OK, vec![], "   ");
        assert_eq!(
            request_json(
                &clouds,
                &settings,
                Method::GET,
                &format!("{base}/empty"),
                None,
                "e",
                "G"
            )
            .await
            .map_err(|e| e.message)?,
            json!({})
        );
        mock.push(StatusCode::INTERNAL_SERVER_ERROR, vec![], "transient");
        mock.push(StatusCode::BAD_REQUEST, vec![], "plain text failure");
        assert!(request_json(
            &clouds,
            &settings,
            Method::POST,
            &format!("{base}/err"),
            Some(&json!({"a":1})),
            "e",
            "G"
        )
        .await
        .is_err());
        assert!(request_json(
            &clouds,
            &settings,
            Method::GET,
            "http://127.0.0.1:1/dead",
            None,
            "e",
            "G"
        )
        .await
        .is_err());

        // 3. open() errors: missing project, wrong resource type, unsupported action kind
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"access_token":"gcp-tok-2","expires_in":3600}"#,
        );
        let empty = Map::new();
        let bad_proj_target = Target {
            account: String::new(),
            ..gcp_target(TYPE_INSTANCE, "vm-1", "us-central1-a", "zone")
        };
        let run_no_proj = Run {
            action_id: "a-noproj",
            kind: STOP_INSTANCE,
            target: &bad_proj_target,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings_no_uri, &run_no_proj)
            .await
            .is_err());

        let t_inst = gcp_target(TYPE_INSTANCE, "vm-1", "us-central1-a", "zone");
        let t_disk = gcp_target(TYPE_VOLUME, "disk-1", "us-central1-a", "zone");
        let t_reg_disk = gcp_target(TYPE_VOLUME, "disk-reg", "us-central1", "region");
        let t_addr = gcp_target(TYPE_ADDRESS, "addr-1", "us-central1", "region");
        let t_gaddr = gcp_target(TYPE_ADDRESS, "gaddr-1", "global", "global");
        let t_img = gcp_target(TYPE_IMAGE, "img-1", "global", "global");

        // Cache token for `settings`
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"access_token":"gcp-tok-3","expires_in":3600}"#,
        );
        // expect_type mismatch & unknown action kind
        let run_mismatch = Run {
            action_id: "a-mis",
            kind: RELEASE_ADDRESS,
            target: &t_inst,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings, &run_mismatch).await.is_err());
        let run_unknown = Run {
            action_id: "a-unk",
            kind: "unknown-kind",
            target: &t_inst,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings, &run_unknown).await.is_err());
        assert!(undo(&clouds, &settings, &run_unknown).await.is_err());

        // 4. resize_instance error paths: invalid status, 404 gone, setMachineType 403, already-resized
        let run_resize = Run {
            action_id: "a-res",
            kind: RESIZE_INSTANCE,
            target: &t_inst,
            to: Some("e2-medium"),
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        mock.push(StatusCode::OK, vec![], r#"{"status":"PROVISIONING","machineType":"zones/us-central1-a/machineTypes/e2-small"}"#);
        assert!(apply(&clouds, &settings, &run_resize).await.is_err());
        mock.push(StatusCode::NOT_FOUND, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_resize).await.is_err());
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"status":"TERMINATED","machineType":"zones/us-central1-a/machineTypes/e2-small"}"#,
        );
        mock.push(
            StatusCode::FORBIDDEN,
            vec![],
            r#"{"error":{"message":"denied"}}"#,
        );
        assert!(apply(&clouds, &settings, &run_resize).await.is_err());
        // Already at target machine type while stopped -> done without start
        let mut p_stopped = Map::new();
        p_stopped.insert("wasRunning".into(), json!(false));
        p_stopped.insert("resized".into(), json!(true));
        let run_resized = Run {
            action_id: "a-res2",
            kind: RESIZE_INSTANCE,
            target: &t_inst,
            to: Some("e2-medium"),
            final_snapshot: false,
            progress: &p_stopped,
            applied: &empty,
        };
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"status":"TERMINATED","machineType":"zones/us-central1-a/machineTypes/e2-medium"}"#,
        );
        assert!(apply(&clouds, &settings, &run_resized)
            .await
            .is_ok_and(|r| r.done));

        // 5. delete_disk error paths: GET 403, non-READY status, snapshot create 403, snapshot GET 403, snapshot FAILED, DELETE 404 / in-use / 403
        let run_del_snap = Run {
            action_id: "a-dd1",
            kind: DELETE_VOLUME,
            target: &t_disk,
            to: None,
            final_snapshot: true,
            progress: &empty,
            applied: &empty,
        };
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_del_snap).await.is_err());
        mock.push(StatusCode::OK, vec![], r#"{"status":"CREATING"}"#);
        assert!(apply(&clouds, &settings, &run_del_snap).await.is_err());
        mock.push(StatusCode::OK, vec![], r#"{"status":"READY"}"#);
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_del_snap).await.is_err());

        let mut p_snap = Map::new();
        p_snap.insert("step".into(), json!("wait-snapshot"));
        p_snap.insert("snapshotId".into(), json!("snap-1"));
        let run_wait_snap = Run {
            action_id: "a-dd2",
            kind: DELETE_VOLUME,
            target: &t_disk,
            to: None,
            final_snapshot: true,
            progress: &p_snap,
            applied: &empty,
        };
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_wait_snap).await.is_err());
        mock.push(StatusCode::OK, vec![], r#"{"status":"FAILED"}"#);
        assert!(apply(&clouds, &settings, &run_wait_snap).await.is_err());

        let run_del_nosnap = Run {
            action_id: "a-dd3",
            kind: DELETE_VOLUME,
            target: &t_disk,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        mock.push(StatusCode::OK, vec![], r#"{"status":"READY"}"#);
        mock.push(StatusCode::NOT_FOUND, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_del_nosnap)
            .await
            .is_ok_and(|r| r.done));
        mock.push(StatusCode::OK, vec![], r#"{"status":"READY"}"#);
        mock.push(StatusCode::BAD_REQUEST, vec![], r#"{"error":{"message":"in use","errors":[{"reason":"resourceInUseByAnotherResource"}]}}"#);
        assert!(apply(&clouds, &settings, &run_del_nosnap).await.is_err());
        mock.push(StatusCode::OK, vec![], r#"{"status":"READY"}"#);
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_del_nosnap).await.is_err());

        // 6. restore_disk with replicaZones + create error
        let mut applied_reg = Map::new();
        applied_reg.insert("snapshotId".into(), json!("snap-r"));
        applied_reg.insert(
            "disk".into(),
            json!({"type": "pd-balanced", "sizeGb": 50, "replicaZones": ["z1", "z2"]}),
        );
        let run_restore_reg = Run {
            action_id: "a-rr",
            kind: DELETE_VOLUME,
            target: &t_reg_disk,
            to: None,
            final_snapshot: true,
            progress: &empty,
            applied: &applied_reg,
        };
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(undo(&clouds, &settings, &run_restore_reg).await.is_err());

        // 7. release_address (global & regional GET 403, DELETE 404 / in-use / 403) & delete_image GET/DELETE 403
        for addr_target in [&t_addr, &t_gaddr] {
            let run_a = Run {
                action_id: "a-ra",
                kind: RELEASE_ADDRESS,
                target: addr_target,
                to: None,
                final_snapshot: false,
                progress: &empty,
                applied: &empty,
            };
            mock.push(StatusCode::FORBIDDEN, vec![], "{}");
            assert!(apply(&clouds, &settings, &run_a).await.is_err());
            mock.push(StatusCode::OK, vec![], r#"{"status":"RESERVED"}"#);
            mock.push(StatusCode::NOT_FOUND, vec![], "{}");
            assert!(apply(&clouds, &settings, &run_a)
                .await
                .is_ok_and(|r| r.done));
            mock.push(StatusCode::OK, vec![], r#"{"status":"RESERVED"}"#);
            mock.push(StatusCode::BAD_REQUEST, vec![], r#"{"error":{"message":"in use","errors":[{"reason":"resourceInUseByAnotherResource"}]}}"#);
            assert!(apply(&clouds, &settings, &run_a).await.is_err());
            mock.push(StatusCode::OK, vec![], r#"{"status":"RESERVED"}"#);
            mock.push(StatusCode::FORBIDDEN, vec![], "{}");
            assert!(apply(&clouds, &settings, &run_a).await.is_err());
        }
        let run_i = Run {
            action_id: "a-di",
            kind: DELETE_IMAGE,
            target: &t_img,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_i).await.is_err());
        mock.push(StatusCode::OK, vec![], r#"{"name":"img-1"}"#);
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_i).await.is_err());

        srv.abort();
        Ok(())
    }

    /// REGRESSION (#21769): After stopping a running Compute Engine instance for a resize,
    /// transient errors and zone stockouts retry as `waiting`; when retries run out, rollback
    /// restores the previous machine type and starts it again; if rollback fails, the error
    /// states the instance is still stopped.
    #[tokio::test]
    async fn gcp_resize_retries_after_stop_rolls_back_on_capacity_and_marks_still_stopped(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mock = Arc::new(GcpMock::default());
        let (base, srv) = start_gcp_mock(Arc::clone(&mock)).await?;
        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "SEC".into(),
                session_token: None,
            },
        )?;
        let settings = gcp_settings(make_sa_json()?);
        let empty = Map::new();
        let target = gcp_target(TYPE_INSTANCE, "web-gcp-1", "us-central1-a", "zonal");

        // OAuth token.
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"access_token":"tok-gcp","expires_in":3600}"#,
        );

        // 1. Transient 503 during wait-stopped returns waiting instead of failing.
        let mut p_wait = Map::new();
        p_wait.insert("step".into(), json!("wait-stopped"));
        p_wait.insert("wasRunning".into(), json!(true));
        p_wait.insert("previous".into(), json!("e2-standard-4"));
        p_wait.insert("waits".into(), json!(1));
        for _ in 0..3 {
            mock.push(
                StatusCode::SERVICE_UNAVAILABLE,
                vec![],
                r#"{"error":{"code":503,"message":"backend unavailable"}}"#,
            );
        }
        let out = apply(
            &clouds,
            &settings,
            &Run {
                action_id: "g1",
                kind: RESIZE_INSTANCE,
                target: &target,
                to: Some("e2-standard-2"),
                final_snapshot: false,
                progress: &p_wait,
                applied: &empty,
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(!out.done);
        assert_eq!(out.waits(), 2);

        // 2. ZONE_RESOURCE_POOL_EXHAUSTED on start-again waits while waits < MAX_WAITS.
        let mut p_start = Map::new();
        p_start.insert("step".into(), json!("start-again"));
        p_start.insert("wasRunning".into(), json!(true));
        p_start.insert("previous".into(), json!("e2-standard-4"));
        p_start.insert("waits".into(), json!(2));
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"status":"TERMINATED","machineType":"zones/us-central1-a/machineTypes/e2-standard-2"}"#,
        );
        mock.push(
            StatusCode::NOT_FOUND,
            vec![],
            r#"{"error":{"code":404,"message":"ZONE_RESOURCE_POOL_EXHAUSTED"}}"#,
        );
        let cap_wait = apply(
            &clouds,
            &settings,
            &Run {
                action_id: "g2",
                kind: RESIZE_INSTANCE,
                target: &target,
                to: Some("e2-standard-2"),
                final_snapshot: false,
                progress: &p_start,
                applied: &empty,
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(!cap_wait.done);
        assert_eq!(cap_wait.waits(), 3);

        // 3. Once waits reaches MAX_WAITS, rollback restores e2-standard-4 and starts it again.
        let mut p_exhausted = p_start.clone();
        p_exhausted.insert("waits".into(), json!(MAX_WAITS));
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"status":"TERMINATED","machineType":"zones/us-central1-a/machineTypes/e2-standard-2"}"#,
        );
        mock.push(
            StatusCode::NOT_FOUND,
            vec![],
            r#"{"error":{"code":404,"message":"ZONE_RESOURCE_POOL_EXHAUSTED"}}"#,
        );
        // Rollback: GET (e2-standard-2) -> setMachineType(e2-standard-4) -> GET (e2-standard-4) -> start.
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"status":"TERMINATED","machineType":"zones/us-central1-a/machineTypes/e2-standard-2"}"#,
        );
        mock.push(StatusCode::OK, vec![], r#"{"status":"DONE"}"#);
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"status":"TERMINATED","machineType":"zones/us-central1-a/machineTypes/e2-standard-4"}"#,
        );
        mock.push(StatusCode::OK, vec![], r#"{"status":"DONE"}"#);
        let err = apply(
            &clouds,
            &settings,
            &Run {
                action_id: "g3",
                kind: RESIZE_INSTANCE,
                target: &target,
                to: Some("e2-standard-2"),
                final_snapshot: false,
                progress: &p_exhausted,
                applied: &empty,
            },
        )
        .await
        .err()
        .ok_or("exhausted gcp resize should fail after rollback")?;
        assert!(
            err.message
                .contains("left a e2-standard-4 and started again"),
            "unexpected rollback message: {}",
            err.message
        );

        // 4. Failed rollback marks instance as still stopped.
        let mut p_rb = Map::new();
        p_rb.insert("step".into(), json!("rollback"));
        p_rb.insert("wasRunning".into(), json!(true));
        p_rb.insert("previous".into(), json!("e2-standard-4"));
        p_rb.insert("rollbackReason".into(), json!("Zone exhausted."));
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"status":"TERMINATED","machineType":"zones/us-central1-a/machineTypes/e2-standard-4"}"#,
        );
        mock.push(
            StatusCode::FORBIDDEN,
            vec![],
            r#"{"error":{"code":403,"message":"denied"}}"#,
        );
        let stopped_err = apply(
            &clouds,
            &settings,
            &Run {
                action_id: "g4",
                kind: RESIZE_INSTANCE,
                target: &target,
                to: Some("e2-standard-2"),
                final_snapshot: false,
                progress: &p_rb,
                applied: &empty,
            },
        )
        .await
        .err()
        .ok_or("failed gcp rollback should fail")?;
        assert!(
            stopped_err.message.contains("is still stopped"),
            "failed gcp rollback must say instance is still stopped: {}",
            stopped_err.message
        );

        srv.abort();
        Ok(())
    }
}
