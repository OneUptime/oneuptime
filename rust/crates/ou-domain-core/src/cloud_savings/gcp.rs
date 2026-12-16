//! Google Cloud: a Compute Engine instance stopped, and started again (Node's
//! `Cloud/GcpSavingsActions.ts`), signed in as the connection's service account.

use super::cloud::{
    capitalized, scrub, split_list, CloudError, ConnectionSettings, FailureKind, StepOutcome,
};
use super::clouds::{not_ported, Clouds, Run, KIND_STOP_INSTANCE};
use super::target::{GCP, TYPE_ADDRESS, TYPE_IMAGE, TYPE_INSTANCE, TYPE_VOLUME};
use crate::live_clients::sign_gcp_service_account_jwt;
use chrono::Utc;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::Value;

const PROVIDER_TITLE: &str = "Google Cloud";
/// What a savings change needs: Compute Engine's read and write scope.
pub const COMPUTE_SCOPE: &str = "https://www.googleapis.com/auth/compute";
const INSTANCE_GET: &str = "compute.instances.get";
const INSTANCE_STOP: &str = "compute.instances.stop";
const INSTANCE_START: &str = "compute.instances.start";
/// The permissions a refusal may name (`Required 'compute.x.y' permission`).
const PERMISSIONS: [&str; 3] = [INSTANCE_GET, INSTANCE_STOP, INSTANCE_START];
/// Up, or on its way up.
const UP_STATES: [&str; 3] = ["RUNNING", "PROVISIONING", "STAGING"];
/// Down: stopped, and billed for its disks only.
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
    /// "projects/p/zones/z/instances/i", each part encoded.
    path: String,
    /// What the resource is called in a sentence: "instance web-1".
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
struct Key {
    client_email: String,
    private_key: String,
    token_uri: String,
    project_id: String,
}

fn read_key(settings: &ConnectionSettings) -> Result<Key, CloudError> {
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
    let key = Key {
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

async fn sign_in(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    key: &Key,
) -> Result<String, CloudError> {
    let cache_key = format!(
        "gcp|{}|{}|{COMPUTE_SCOPE}",
        settings.connection_id, key.client_email
    );
    if let Some(token) = clouds.kept_token(&cache_key) {
        return Ok(token);
    }
    let assertion = sign_gcp_service_account_jwt(
        &key.client_email,
        &key.private_key,
        &key.token_uri,
        COMPUTE_SCOPE,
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
    let place: Vec<&str> = match target.gcp_scope.as_deref() {
        Some("region") => vec!["regions", target.location.as_str()],
        Some("global") => vec!["global"],
        _ => vec!["zones", target.location.as_str()],
    };
    let path = std::iter::once("projects")
        .chain(std::iter::once(target.account.as_str()))
        .chain(place)
        .chain(["instances", target.id.as_str()])
        .map(|part| utf8_percent_encode(part, COMPONENT).to_string())
        .collect::<Vec<_>>()
        .join("/");
    let token = sign_in(clouds, settings, &key).await?;
    Ok(GcpCall { token, path, what })
}

/// What Google said of a failure, in its own words.
fn google_message(error: &CloudError) -> String {
    serde_json::from_str::<Value>(&error.body)
        .ok()
        .and_then(|body| {
            body.get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| error.message.clone())
}

fn explain(error: CloudError, what: &str, permission: &str) -> CloudError {
    if error.kind == FailureKind::Permission {
        let message = google_message(&error);
        let named = message
            .split("Required '")
            .nth(1)
            .and_then(|rest| rest.split('\'').next())
            .filter(|p| PERMISSIONS.contains(p))
            .unwrap_or(permission)
            .to_string();
        return CloudError {
            message: format!(
                "Google Cloud refused {named} on {what}: the service account may not do it. Set the connection's Savings actions to on, and run its setup command again."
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

async fn request(
    clouds: &Clouds,
    call: &GcpCall,
    action: Option<&str>,
    step: &str,
) -> Result<Value, CloudError> {
    let url = match action {
        Some(action) => format!("{}/{}/{action}", clouds.endpoints.gcp_compute(), call.path),
        None => format!("{}/{}", clouds.endpoints.gcp_compute(), call.path),
    };
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let builder = match action {
            Some(_) => clouds.http.post(&url).body(Vec::<u8>::new()),
            None => clouds.http.get(&url),
        };
        let sent = builder
            .bearer_auth(&call.token)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await;
        let response = match sent {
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
        let body = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            return Ok(serde_json::from_str(&body).unwrap_or(Value::Null));
        }
        if matches!(status, 429 | 500 | 502 | 503 | 504) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        let error = CloudError::from_status(String::new(), status, scrub(&body, &[&call.token]));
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

/// An instance's status ("RUNNING", "TERMINATED", ...), or `None` when it is gone.
async fn read_instance(clouds: &Clouds, call: &GcpCall) -> Result<Option<String>, CloudError> {
    match request(clouds, call, None, "instance request").await {
        Ok(instance) => Ok(Some(
            instance
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        )),
        Err(error) if error.status == Some(404) => Ok(None),
        Err(error) => Err(explain(error, &call.what, INSTANCE_GET)),
    }
}

async fn instance_action(clouds: &Clouds, call: &GcpCall, stop: bool) -> Result<(), CloudError> {
    request(
        clouds,
        call,
        Some(if stop { "stop" } else { "start" }),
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
    let Some(status) = read_instance(clouds, call).await? else {
        return Err(instance_gone(call));
    };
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
    instance_action(clouds, call, true).await?;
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
    let Some(status) = read_instance(clouds, call).await? else {
        return Err(instance_gone(call));
    };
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
    instance_action(clouds, call, false).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Started {} again.", call.what),
    ))
}

fn expect_instance(call: &GcpCall, run: &Run<'_>) -> Result<(), CloudError> {
    if run.target.target_type == TYPE_INSTANCE {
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
    if run.kind != KIND_STOP_INSTANCE {
        return Err(not_ported(run.kind));
    }
    let call = open(clouds, settings, run).await?;
    expect_instance(&call, run)?;
    stop_instance(clouds, &call, run).await
}

/// Takes one step of a change back in Google Cloud.
pub async fn undo(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    if run.kind != KIND_STOP_INSTANCE {
        return Err(not_ported(run.kind));
    }
    let call = open(clouds, settings, run).await?;
    expect_instance(&call, run)?;
    start_instance(clouds, &call, run).await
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
    fn path_parts_are_encoded_as_encode_uri_component_does() {
        assert_eq!(
            utf8_percent_encode("a b/c(d)", COMPONENT).to_string(),
            "a%20b%2Fc(d)"
        );
    }
}
