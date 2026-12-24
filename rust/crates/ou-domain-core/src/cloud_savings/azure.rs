//! Azure (Node's `Cloud/AzureSavingsActions.ts`), through Resource Manager with the
//! connection's app, as its Savings actions role lets it:
//!
//! - StopInstance: the VM deallocated - the one stop Azure stops billing a VM's compute
//!   for - and started again.
//! - DeleteVolume: an unattached managed disk deleted, after a final snapshot (incremental,
//!   which costs what the disk holds, not its size) has succeeded; made again from it, with
//!   its name, location, zones, SKU and tags.
//! - DeleteSnapshot, ReleaseAddress: a snapshot deleted, a public IP associated with
//!   nothing deleted. Never undone.
//! - ResizeInstance: the VM's `hardwareProfile.vmSize` PATCHed (Azure restarts it to
//!   resize it), and back.
//!
//! Every step reads before it writes, so run twice it does no more than once; a PATCH names
//! the one setting it changes, never the VM whole. A refusal says which permission the role
//! lacks and which setting grants it; a lock says so, in Azure's words; a connection that
//! names its subscriptions changes nothing outside them.

use super::cloud::{
    capitalized, final_snapshot_name, js_number, js_string, kept_text, number_json, scrub,
    split_list, text_at, CloudError, ConnectionSettings, Endpoints, FailureKind, StepOutcome,
    ACTION_TAG_KEY,
};
use super::clouds::{needs, not_made, Clouds, Run, CANNOT_BE_UNDONE};
use super::plan::{
    DELETE_SNAPSHOT, DELETE_VOLUME, RELEASE_ADDRESS, RESIZE_INSTANCE, STOP_INSTANCE,
};
use super::starts::{was_started, with_started};
use super::target::{AZURE, TYPE_ADDRESS, TYPE_INSTANCE, TYPE_SNAPSHOT, TYPE_VOLUME};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use reqwest::Method;
use serde_json::{json, Map, Value};

const PROVIDER_TITLE: &str = "Azure";
const COMPUTE_API_VERSION: &str = "2024-03-01";
const DISK_API_VERSION: &str = "2023-04-02";
const NETWORK_API_VERSION: &str = "2023-09-01";

/// The SKU a final snapshot is kept on: standard HDD, the cheapest.
const SNAPSHOT_SKU: &str = "Standard_LRS";

// The permission each call needs, named in a refusal - each one Savings actions grants.
const VM_READ: &str = "Microsoft.Compute/virtualMachines/read";
const VM_DEALLOCATE: &str = "Microsoft.Compute/virtualMachines/deallocate/action";
const VM_START: &str = "Microsoft.Compute/virtualMachines/start/action";
const VM_WRITE: &str = "Microsoft.Compute/virtualMachines/write";
const DISK_READ: &str = "Microsoft.Compute/disks/read";
const DISK_WRITE: &str = "Microsoft.Compute/disks/write";
const DISK_DELETE: &str = "Microsoft.Compute/disks/delete";
const SNAPSHOT_READ: &str = "Microsoft.Compute/snapshots/read";
const SNAPSHOT_WRITE: &str = "Microsoft.Compute/snapshots/write";
const SNAPSHOT_DELETE: &str = "Microsoft.Compute/snapshots/delete";
const PUBLIC_IP_READ: &str = "Microsoft.Network/publicIPAddresses/read";
const PUBLIC_IP_DELETE: &str = "Microsoft.Network/publicIPAddresses/delete";

/// The one permission only the resize choice grants.
const RESIZE_PERMISSIONS: [&str; 1] = [VM_WRITE];

/// How a connection reaches Resource Manager, and the resource it changes.
struct AzureCall {
    management: String,
    token: String,
    arm_id: String,
    /// What the resource is called in a sentence: "VM web-01".
    what: String,
    secret: String,
}

fn describe(target_type: &str, id: &str) -> String {
    match target_type {
        TYPE_INSTANCE => format!("VM {id}"),
        TYPE_VOLUME => format!("disk {id}"),
        TYPE_SNAPSHOT => format!("snapshot {id}"),
        TYPE_ADDRESS => format!("public IP {id}"),
        _ => id.to_string(),
    }
}

/// Returns true when `value` is a canonical 36-character GUID.
pub fn is_guid(value: &str) -> bool {
    uuid::Uuid::parse_str(value.trim()).is_ok() && value.trim().len() == 36
}

/// Returns true when `value` is a valid Entra ID tenant GUID or verified domain.
pub fn is_tenant(value: &str) -> bool {
    let value = value.trim();
    if is_guid(value) {
        return true;
    }
    let labels: Vec<&str> = value.split('.').collect();
    (2..=11).contains(&labels.len())
        && labels.iter().all(|label| {
            let bytes = label.as_bytes();
            !bytes.is_empty()
                && bytes.len() <= 63
                && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
                && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
                && bytes
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        })
}

/// An ARM id OneUptime may send a request to: "/subscriptions/...", nothing that leaves it.
pub fn is_resource_id(value: &str) -> bool {
    value.starts_with("/subscriptions/")
        && !value.contains("..")
        && !value.contains(['?', '#', '\\', ' '])
        && value.split('/').skip(1).all(|part| !part.is_empty())
}

/// Microsoft Entra refuses an expired client secret with AADSTS7000222.
pub fn explain_expired_secret(error: CloudError) -> CloudError {
    if format!("{} {}", error.body, error.message).contains("AADSTS7000222") {
        return CloudError {
            message: "The app's client secret has expired. Run the setup command again and paste what it prints.".to_string(),
            kind: FailureKind::Authentication,
            ..error
        };
    }
    error
}

/// Signs the connection's app in to Resource Manager (Microsoft Entra ID's client credentials):
/// a token kept until shortly before it ends. Also what a read of costs signs in with.
pub async fn sign_in(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    us_government: bool,
) -> Result<String, CloudError> {
    sign_in_for(
        clouds,
        settings,
        us_government,
        Endpoints::azure_scope(us_government),
    )
    .await
}

/// The same for another of the cloud's resources, by its `scope`: a data plane's - an Event Hubs
/// namespace's own address, `https://<namespace>.servicebus.windows.net/.default` (Node's
/// `getDataPlaneToken`), where the role the app holds decides what it may do.
pub async fn sign_in_for(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    us_government: bool,
    scope: &str,
) -> Result<String, CloudError> {
    let tenant = settings.config_text("tenantId");
    let client_id = settings.config_text("clientId");
    let secret = settings.secret_text("clientSecret");
    let key = format!(
        "azure|{}|{tenant}|{client_id}|{us_government}|{scope}",
        settings.connection_id
    );
    if let Some(token) = clouds.kept_token(&key) {
        return Ok(token);
    }
    let url = format!(
        "{}/{}/oauth2/v2.0/token",
        clouds.endpoints.azure_login(us_government),
        utf8_percent_encode(&tenant, super::cloud::URI_COMPONENT)
    );
    let form = format!(
        "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
        utf8_percent_encode(&client_id, NON_ALPHANUMERIC),
        utf8_percent_encode(&secret, NON_ALPHANUMERIC),
        utf8_percent_encode(scope, NON_ALPHANUMERIC),
    );
    let response = clouds
        .http
        .post(&url)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .header(reqwest::header::ACCEPT, "application/json")
        .body(form)
        .send()
        .await
        .map_err(|e| CloudError::unreachable("Microsoft Entra ID", "token request", &e))?;
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let description = parsed
            .get("error_description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        let mut error = CloudError::from_status(
            scrub(
                &format!(
                    "Microsoft Entra ID did not sign the app in (HTTP {status}): {description}"
                ),
                &[&secret],
            ),
            status,
            scrub(&body, &[&secret]),
        );
        if matches!(status, 400 | 401) {
            error.kind = FailureKind::Authentication;
        }
        return Err(explain_expired_secret(error));
    }
    let token = parsed
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if token.is_empty() {
        return Err(CloudError::settings(
            "Microsoft Entra ID did not return an access token.",
        ));
    }
    let expires_in = parsed
        .get("expires_in")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(3600);
    clouds.keep_token(key, &token, expires_in);
    Ok(token)
}

/// One signed Azure Resource Manager request (`GET`/`PUT`/`POST`/`PATCH`/`DELETE`) using the
/// connection's app credentials, with optional `If-Match` header. Retries transient `429`/`5xx`
/// responses, never retries `412` (so callers re-read ETags cleanly).
pub async fn arm_request(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    method: Method,
    path_and_query: &str,
    body: Option<&Value>,
    if_match: Option<&str>,
    step: &str,
) -> Result<Value, CloudError> {
    if !is_tenant(&settings.config_text("tenantId")) {
        return Err(CloudError::settings(
            "Directory (tenant) ID must be a GUID or a verified domain such as contoso.onmicrosoft.com.",
        ));
    }
    if !is_guid(&settings.config_text("clientId")) {
        return Err(CloudError::settings(
            "Application (client) ID must be a GUID.",
        ));
    }
    let secret = settings.secret_text("clientSecret");
    if secret.is_empty() {
        return Err(CloudError::settings("Client secret is required."));
    }
    let cloud = {
        let value = settings.config_text("cloud").to_lowercase();
        if value.is_empty() {
            "public".to_string()
        } else {
            value
        }
    };
    if cloud != "public" && cloud != "usgov" {
        return Err(CloudError::settings(format!(
            "Cloud must be \"public\" or \"usgov\"; received \"{cloud}\"."
        )));
    }
    let us_government = cloud == "usgov";
    let token = sign_in(clouds, settings, us_government).await?;
    let url = format!(
        "{}{path_and_query}",
        clouds.endpoints.azure_management(us_government)
    );
    let payload = body.map(Value::to_string);
    let secrets: [&str; 2] = [&secret, &token];
    let safe_to_repeat = method == Method::GET || if_match.is_some();
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let mut req = clouds
            .http
            .request(method.clone(), &url)
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(etag) = if_match.filter(|e| !e.trim().is_empty()) {
            req = req.header(reqwest::header::IF_MATCH, etag);
        }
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
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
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
        if status != 412
            && (status == 429 || (matches!(status, 500 | 502 | 503 | 504) && safe_to_repeat))
            && attempt < clouds.attempts
        {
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
                &format!("{PROVIDER_TITLE} {step} failed with HTTP {status}: {detail}"),
                &secrets,
            ),
            status,
            scrub(&text, &secrets),
        ));
    }
}

async fn open(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    run: &Run<'_>,
) -> Result<AzureCall, CloudError> {
    let target = run.target;
    let what = describe(&target.target_type, &target.id);
    if !is_tenant(&settings.config_text("tenantId")) {
        return Err(CloudError::settings(
            "Directory (tenant) ID must be a GUID or a verified domain such as contoso.onmicrosoft.com.",
        ));
    }
    if !is_guid(&settings.config_text("clientId")) {
        return Err(CloudError::settings(
            "Application (client) ID must be a GUID.",
        ));
    }
    if settings.secret_text("clientSecret").is_empty() {
        return Err(CloudError::settings("Client secret is required."));
    }
    let cloud = {
        let value = settings.config_text("cloud").to_lowercase();
        if value.is_empty() {
            "public".to_string()
        } else {
            value
        }
    };
    if cloud != "public" && cloud != "usgov" {
        return Err(CloudError::settings(format!(
            "Cloud must be \"public\" or \"usgov\"; received \"{cloud}\"."
        )));
    }
    let arm_id = target.arm_id.as_deref().unwrap_or("").trim().to_string();
    if target.provider != AZURE || arm_id.is_empty() || !is_resource_id(&arm_id) {
        return Err(CloudError::settings(format!(
            "{} is not an Azure resource OneUptime can change.",
            capitalized(&what)
        )));
    }
    let named = split_list(&settings.config_text("subscriptionIds"));
    if !named.is_empty()
        && !named
            .iter()
            .any(|id| id.eq_ignore_ascii_case(&target.account))
    {
        return Err(CloudError::settings(format!(
            "{} is in subscription {}, which this connection does not read.",
            capitalized(&what),
            target.account
        )));
    }
    let us_government = cloud == "usgov";
    let token = sign_in(clouds, settings, us_government).await?;
    Ok(AzureCall {
        management: clouds.endpoints.azure_management(us_government),
        token,
        arm_id,
        what,
        secret: settings.secret_text("clientSecret"),
    })
}

/// What Azure said of a failure, in its own words.
pub fn arm_message(error: &CloudError) -> String {
    serde_json::from_str::<Value>(&error.body)
        .ok()
        .and_then(|body| {
            body.get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .map(|m| m.trim().to_string())
        })
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| error.message.clone())
}

/// Whether Azure refused because a lock holds the resource (`ScopeLocked`), read from its
/// words - "...because following scope(s) are locked" - as well as its code (`isLocked`).
pub fn is_locked(error: &CloudError) -> bool {
    if error.status != Some(409) {
        return false;
    }
    let text = format!("{} {}", error.body, error.message).to_lowercase();
    ["scopelocked", "scope(s) are locked", "is locked"]
        .iter()
        .any(|words| text.contains(words))
}

/// A refusal, said with the permission the role lacks and the setting that grants it; an
/// expired secret, a resource that is gone and a lock, as what they are; anything else as
/// Azure said it.
fn explain(error: CloudError, what: &str, permission: &str) -> CloudError {
    match (error.kind, error.status) {
        (FailureKind::Authentication, _) => explain_expired_secret(error),
        (FailureKind::Permission, _) => CloudError {
            message: format!(
                "Azure refused {permission} on {what}: the app may not do it. Set the connection's Savings actions to {}, and run its setup command again.",
                if RESIZE_PERMISSIONS.contains(&permission) {
                    "\"Stop, start, clean up and resize\""
                } else {
                    "on"
                }
            ),
            ..error
        },
        (_, Some(404)) => CloudError {
            message: format!(
                "{} was not found: it may have been deleted or moved.",
                capitalized(what)
            ),
            kind: FailureKind::Settings,
            ..error
        },
        (_, Some(409)) => CloudError {
            message: format!(
                "Azure would not change {what} now - a lock on it, or an operation in progress: {}",
                arm_message(&error)
            ),
            kind: FailureKind::Other,
            ..error
        },
        _ => error,
    }
}

/// One Resource Manager request - a JSON body for a PUT or a PATCH - sent again after a
/// failure for now: each sets what it sets once, deleting what is gone deletes nothing more.
async fn request(
    clouds: &Clouds,
    call: &AzureCall,
    method: Method,
    url: &str,
    body: Option<&Value>,
    step: &str,
) -> Result<Value, CloudError> {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let mut builder = clouds
            .http
            .request(method.clone(), url)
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
        let secrets = [call.secret.as_str(), call.token.as_str()];
        let error = CloudError::from_status(String::new(), status, scrub(&text, &secrets));
        let message = arm_message(&error);
        return Err(CloudError {
            message: scrub(
                &format!("{PROVIDER_TITLE} {step} failed with HTTP {status}: {message}"),
                &secrets,
            ),
            ..error
        });
    }
}

/// A resource, or an action of it, under the management host, with its api-version.
fn url_of(call: &AzureCall, path: &str, api_version: &str) -> String {
    format!("{}{path}?api-version={api_version}", call.management)
}

/// The name at the end of an ARM id.
fn name_of(arm_id: &str) -> &str {
    arm_id.rsplit('/').next().unwrap_or(arm_id)
}

/// A VM, as a step reads it.
#[derive(Debug)]
struct AzureVm {
    /// Its power state, as its instance view's `PowerState/...` code says: "running",
    /// "deallocated", ...
    power_state: String,
    /// Why Azure's last change of it failed, in Azure's words; empty when it did not fail.
    failure: String,
    /// `Standard_D2s_v5`, ...
    vm_size: String,
}

/// A VM, or `None` when it is gone.
async fn read_vm(clouds: &Clouds, call: &AzureCall) -> Result<Option<AzureVm>, CloudError> {
    // The instance view holds the power state, as Azure's docs write it.
    let url = format!(
        "{}&$expand=instanceView",
        url_of(call, &call.arm_id, COMPUTE_API_VERSION)
    );
    let vm = match request(clouds, call, Method::GET, &url, None, "VM request").await {
        Ok(vm) => vm,
        // A subscription that Azure does not find says nothing of the VM.
        Err(error) if error.status == Some(404) && !error.body.contains("SubscriptionNotFound") => {
            return Ok(None)
        }
        Err(error) => return Err(explain(error, &call.what, VM_READ)),
    };
    let statuses = vm
        .pointer("/properties/instanceView/statuses")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let code_of = |status: &Value| text_at(status.get("code")).to_lowercase();
    let power_state = statuses
        .iter()
        .find_map(|status| {
            let code = code_of(status);
            code.strip_prefix("powerstate/").map(str::to_string)
        })
        .unwrap_or_default();
    let failure = statuses
        .iter()
        .find(|status| code_of(status).starts_with("provisioningstate/failed"))
        .map(|status| text_at(status.get("message")))
        .unwrap_or_default();
    Ok(Some(AzureVm {
        power_state,
        failure,
        vm_size: text_at(vm.pointer("/properties/hardwareProfile/vmSize")),
    }))
}

async fn vm_action(clouds: &Clouds, call: &AzureCall, deallocate: bool) -> Result<(), CloudError> {
    let action = if deallocate { "deallocate" } else { "start" };
    let url = url_of(
        call,
        &format!("{}/{action}", call.arm_id),
        COMPUTE_API_VERSION,
    );
    request(
        clouds,
        call,
        Method::POST,
        &url,
        None,
        if deallocate {
            "VM deallocate"
        } else {
            "VM start"
        },
    )
    .await
    .map(|_| ())
    .map_err(|error| {
        explain(
            error,
            &call.what,
            if deallocate { VM_DEALLOCATE } else { VM_START },
        )
    })
}

fn vm_gone(call: &AzureCall) -> CloudError {
    CloudError::gone(format!(
        "{} was not found: it may have been deleted.",
        capitalized(&call.what)
    ))
}

fn expect_type(call: &AzureCall, run: &Run<'_>, target_type: &str) -> Result<(), CloudError> {
    if run.target.target_type == target_type {
        return Ok(());
    }
    Err(CloudError::settings(format!(
        "OneUptime does not make a change of this kind to {}: {}.",
        call.what, run.kind
    )))
}

async fn stop_vm(
    clouds: &Clouds,
    call: &AzureCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let Some(vm) = read_vm(clouds, call).await? else {
        return Err(vm_gone(call));
    };
    let state = vm.power_state;
    if state == "deallocated" || state == "deallocating" {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!(
                "{} was already deallocated; nothing changed.",
                capitalized(&call.what)
            ),
        ));
    }
    vm_action(clouds, call, true).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        if state == "stopped" {
            format!(
                "Deallocated {}: it was stopped but still allocated, which Azure still bills. Its disks are kept, and it can be started again.",
                call.what
            )
        } else {
            format!(
                "Deallocated {}, so Azure no longer bills its compute. Its disks are kept, and it can be started again.",
                call.what
            )
        },
    ))
}

/// A start, done once the VM runs: Azure takes the start first and looks for room for the VM
/// after that.
async fn start_vm(
    clouds: &Clouds,
    call: &AzureCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let Some(vm) = read_vm(clouds, call).await? else {
        return Err(vm_gone(call));
    };
    let was_started = was_started(run.progress);
    let started = || format!("Started {} again.", call.what);
    match vm.power_state.as_str() {
        "running" => Ok(StepOutcome::done(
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
        )),
        "starting" => Ok(StepOutcome::waiting(
            run.progress,
            format!("Waiting for {} to start.", call.what),
        )),
        _ if was_started => Err(CloudError::not_now(format!(
            "Azure took the start of {}, but it does not run: {}",
            call.what,
            if vm.failure.is_empty() {
                "it may have no room for it just now."
            } else {
                vm.failure.as_str()
            }
        ))),
        // A deallocate still under way: Azure refuses a start until it is done.
        "deallocating" | "stopping" => Ok(StepOutcome::waiting(
            run.progress,
            format!("Waiting for {} to deallocate.", call.what),
        )),
        _ => {
            vm_action(clouds, call, false).await?;
            let progress = with_started(run.progress);
            let runs = matches!(
                read_vm(clouds, call).await,
                Ok(Some(vm)) if vm.power_state == "running"
            );
            Ok(if runs {
                StepOutcome::done(&progress, true, started())
            } else {
                StepOutcome::waiting(&progress, format!("Waiting for {} to start.", call.what))
            })
        }
    }
}

/// A resize: the one setting, PATCHed. Azure restarts the VM to make it - or answers that
/// the size cannot be had where the VM runs, which is said in Azure's words, the VM left
/// as it was.
async fn resize_vm(
    clouds: &Clouds,
    call: &AzureCall,
    run: &Run<'_>,
    to: &str,
) -> Result<StepOutcome, CloudError> {
    let Some(vm) = read_vm(clouds, call).await? else {
        return Err(vm_gone(call));
    };
    if vm.vm_size.to_lowercase() == to.to_lowercase() {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!(
                "{} was already {to}; nothing changed.",
                capitalized(&call.what)
            ),
        ));
    }
    let patched = request(
        clouds,
        call,
        Method::PATCH,
        &url_of(call, &call.arm_id, COMPUTE_API_VERSION),
        Some(&json!({ "properties": { "hardwareProfile": { "vmSize": to } } })),
        "VM size update",
    )
    .await;
    if let Err(error) = patched {
        if !matches!(
            error.kind,
            FailureKind::Permission | FailureKind::Authentication
        ) && !is_locked(&error)
            && matches!(error.status, Some(400 | 409))
        {
            return Err(CloudError::settings(format!(
                "Azure would not make {} a {to}, so it was left {}. {}",
                call.what,
                if vm.vm_size.is_empty() {
                    "the size it was".to_string()
                } else {
                    format!("a {}", vm.vm_size)
                },
                arm_message(&error)
            )));
        }
        return Err(explain(error, &call.what, VM_WRITE));
    }
    let mut progress = run.progress.clone();
    progress.insert("previous".into(), json!(vm.vm_size));
    Ok(StepOutcome::done(
        &progress,
        true,
        format!(
            "Resized {} from {} to {to}. Azure restarts it to do so.",
            call.what, vm.vm_size
        ),
    ))
}

/// The ARM id of a snapshot in the same resource group as the disk it is of.
fn snapshot_id_of(run: &Run<'_>, name: &str) -> String {
    format!(
        "/subscriptions/{}/resourceGroups/{}/providers/Microsoft.Compute/snapshots/{name}",
        run.target.account,
        run.target.resource_group.as_deref().unwrap_or("")
    )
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

/// An unattached disk deleted, in its steps: read it (still unattached), its final
/// snapshot made and waited for, then the delete. What it was is kept, to make it again
/// from the snapshot.
async fn delete_disk(
    clouds: &Clouds,
    call: &AzureCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let what = capitalized(&call.what);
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
        let snapshot_id = kept_text(&progress, "snapshotId").to_string();
        match step.as_str() {
            "start" => {
                let disk = match request(
                    clouds,
                    call,
                    Method::GET,
                    &url_of(call, &call.arm_id, DISK_API_VERSION),
                    None,
                    "disk request",
                )
                .await
                {
                    Ok(disk) => disk,
                    Err(error) if error.status == Some(404) => {
                        return Ok(deleted_already(&progress))
                    }
                    Err(error) => return Err(explain(error, &call.what, DISK_READ)),
                };
                let managed_by = text_at(disk.get("managedBy"));
                let state = text_at(disk.pointer("/properties/diskState"));
                if !managed_by.is_empty() {
                    return Err(CloudError::settings(format!(
                        "{what} is attached to {} now, so it was not deleted.",
                        name_of(&managed_by)
                    )));
                }
                if !state.is_empty() && state != "Unattached" {
                    return Err(CloudError::settings(format!(
                        "{what} is {state} now, so it was not deleted."
                    )));
                }
                let tags = disk
                    .get("tags")
                    .filter(|tags| tags.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                progress.insert(
                    "disk".into(),
                    json!({
                        "location": text_at(disk.get("location")),
                        "skuName": text_at(disk.pointer("/sku/name")),
                        "zones": texts_of(disk.get("zones")),
                        "tags": tags,
                        "diskSizeGB": number_json(js_number(disk.pointer("/properties/diskSizeGB"))),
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
                let snapshot_id = snapshot_id_of(run, &name);
                let location = text_at(progress.get("disk").and_then(|disk| disk.get("location")));
                request(
                    clouds,
                    call,
                    Method::PUT,
                    &url_of(call, &snapshot_id, DISK_API_VERSION),
                    Some(&json!({
                        "location": location,
                        "sku": { "name": SNAPSHOT_SKU },
                        "tags": { ACTION_TAG_KEY: run.action_id },
                        "properties": {
                            "creationData": {
                                "createOption": "Copy",
                                "sourceResourceId": call.arm_id,
                            },
                            // The first incremental snapshot of a disk holds all of it, for
                            // what it holds.
                            "incremental": true,
                        },
                    })),
                    "final snapshot",
                )
                .await
                .map_err(|error| explain(error, &call.what, SNAPSHOT_WRITE))?;
                progress.insert("snapshotId".into(), json!(snapshot_id));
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
                let state = match request(
                    clouds,
                    call,
                    Method::GET,
                    &url_of(call, &snapshot_id, DISK_API_VERSION),
                    None,
                    "final snapshot request",
                )
                .await
                {
                    Ok(snapshot) => text_at(snapshot.pointer("/properties/provisioningState")),
                    Err(error) if error.status == Some(404) => "Failed".to_string(),
                    Err(error) => {
                        return Err(explain(
                            error,
                            &format!("snapshot {}", name_of(&snapshot_id)),
                            SNAPSHOT_READ,
                        ))
                    }
                };
                if state == "Failed" || state == "Canceled" {
                    return Err(CloudError::settings(format!(
                        "The final snapshot of {} failed, so the disk was not deleted.",
                        call.what
                    )));
                }
                if state != "Succeeded" {
                    return Ok(StepOutcome::waiting(
                        &progress,
                        format!(
                            "Waiting for the final snapshot of {} ({}) to complete.",
                            call.what,
                            name_of(&snapshot_id)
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
                    &url_of(call, &call.arm_id, DISK_API_VERSION),
                    None,
                    "disk delete",
                )
                .await;
                match deleted {
                    Ok(_) => {}
                    Err(error) if error.status == Some(404) => {
                        return Ok(deleted_already(&progress))
                    }
                    Err(error) if error.status == Some(409) && !is_locked(&error) => {
                        return Err(CloudError::settings(format!(
                            "{what} was attached before it could be deleted, so it was kept. {}",
                            arm_message(&error)
                        )))
                    }
                    Err(error) => return Err(explain(error, &call.what, DISK_DELETE)),
                }
                return Ok(StepOutcome::done(
                    &progress,
                    true,
                    if snapshot_id.is_empty() {
                        format!("Deleted {}. No final snapshot was taken.", call.what)
                    } else {
                        format!(
                            "Deleted {}, after a final snapshot ({}) it can be made again from.",
                            call.what,
                            name_of(&snapshot_id)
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
    call: &AzureCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let snapshot_id = kept_text(run.applied, "snapshotId");
    let disk = run
        .applied
        .get("disk")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if snapshot_id.is_empty() {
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
    let location = text_at(disk.get("location"));
    let zones = texts_of(disk.get("zones"));
    let sku_name = text_at(disk.get("skuName"));
    let mut tags = disk
        .get("tags")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    tags.insert(ACTION_TAG_KEY.to_string(), json!(run.action_id));
    let mut body = Map::new();
    body.insert("location".into(), json!(location));
    if !sku_name.is_empty() {
        body.insert("sku".into(), json!({ "name": sku_name }));
    }
    if !zones.is_empty() {
        body.insert("zones".into(), json!(zones));
    }
    body.insert("tags".into(), Value::Object(tags));
    body.insert(
        "properties".into(),
        json!({ "creationData": { "createOption": "Copy", "sourceResourceId": snapshot_id } }),
    );
    // A PUT of the same disk sent again makes the same disk: its name is its key.
    request(
        clouds,
        call,
        Method::PUT,
        &url_of(call, &call.arm_id, DISK_API_VERSION),
        Some(&Value::Object(body)),
        "disk restore",
    )
    .await
    .map_err(|error| explain(error, &call.what, DISK_WRITE))?;
    let mut progress = run.progress.clone();
    progress.insert("restoredId".into(), json!(call.arm_id));
    Ok(StepOutcome::done(
        &progress,
        true,
        format!(
            "Made {} again from its final snapshot {}, in {}. Attach it where it was used.",
            call.what,
            name_of(snapshot_id),
            if location.is_empty() {
                "its location"
            } else {
                location.as_str()
            }
        ),
    ))
}

async fn delete_snapshot(
    clouds: &Clouds,
    call: &AzureCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let url = url_of(call, &call.arm_id, DISK_API_VERSION);
    match request(clouds, call, Method::GET, &url, None, "snapshot request").await {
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
        Err(error) => return Err(explain(error, &call.what, SNAPSHOT_READ)),
    }
    request(clouds, call, Method::DELETE, &url, None, "snapshot delete")
        .await
        .map_err(|error| explain(error, &call.what, SNAPSHOT_DELETE))?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Deleted {}.", call.what),
    ))
}

async fn release_public_ip(
    clouds: &Clouds,
    call: &AzureCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let url = url_of(call, &call.arm_id, NETWORK_API_VERSION);
    let address = match request(clouds, call, Method::GET, &url, None, "public IP request").await {
        Ok(address) => address,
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
        Err(error) => return Err(explain(error, &call.what, PUBLIC_IP_READ)),
    };
    let ip = text_at(address.pointer("/properties/ipAddress"));
    let named = if ip.is_empty() {
        call.what.clone()
    } else {
        format!("{} ({ip})", call.what)
    };
    let user = [
        text_at(address.pointer("/properties/ipConfiguration/id")),
        text_at(address.pointer("/properties/natGateway/id")),
    ]
    .into_iter()
    .find(|user| !user.is_empty());
    if let Some(user) = user {
        // ".../networkInterfaces/web-nic/ipConfigurations/ipconfig1": what holds it.
        let parts: Vec<&str> = user.split('/').collect();
        let holder = match parts.as_slice() {
            [.., holder, "ipConfigurations", _] => *holder,
            _ => name_of(&user),
        };
        return Err(CloudError::settings(format!(
            "{} is associated with {holder} now, so it was not released.",
            capitalized(&named)
        )));
    }
    request(clouds, call, Method::DELETE, &url, None, "public IP delete")
        .await
        .map_err(|error| explain(error, &call.what, PUBLIC_IP_DELETE))?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Released {named}: its address goes back to Azure and cannot be had again."),
    ))
}

/// Makes one step of a change in Azure.
pub async fn apply(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    match run.kind {
        STOP_INSTANCE => {
            let call = open(clouds, settings, run).await?;
            expect_type(&call, run, TYPE_INSTANCE)?;
            stop_vm(clouds, &call, run).await
        }
        DELETE_VOLUME => {
            let call = open(clouds, settings, run).await?;
            expect_type(&call, run, TYPE_VOLUME)?;
            delete_disk(clouds, &call, run).await
        }
        DELETE_SNAPSHOT => {
            let call = open(clouds, settings, run).await?;
            expect_type(&call, run, TYPE_SNAPSHOT)?;
            delete_snapshot(clouds, &call, run).await
        }
        RELEASE_ADDRESS => {
            let call = open(clouds, settings, run).await?;
            expect_type(&call, run, TYPE_ADDRESS)?;
            release_public_ip(clouds, &call, run).await
        }
        RESIZE_INSTANCE => {
            let to = needs(run.to, "which size to resize to")?;
            let call = open(clouds, settings, run).await?;
            expect_type(&call, run, TYPE_INSTANCE)?;
            resize_vm(clouds, &call, run, to).await
        }
        other => Err(not_made(PROVIDER_TITLE, other)),
    }
}

/// Takes one step of a change back in Azure: starts a VM that was deallocated, sizes back
/// one that was resized, makes a deleted disk again from its final snapshot. What cannot
/// be undone says why. Its steps are its own (`run.progress`); what the change did is
/// `run.applied`.
pub async fn undo(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    match run.kind {
        STOP_INSTANCE => {
            let call = open(clouds, settings, run).await?;
            expect_type(&call, run, TYPE_INSTANCE)?;
            start_vm(clouds, &call, run).await
        }
        DELETE_VOLUME => {
            let call = open(clouds, settings, run).await?;
            restore_disk(clouds, &call, run).await
        }
        RESIZE_INSTANCE => {
            let previous = needs(
                Some(kept_text(run.applied, "previous")),
                "what the VM's size was",
            )?;
            let call = open(clouds, settings, run).await?;
            resize_vm(clouds, &call, run, previous).await
        }
        DELETE_SNAPSHOT | RELEASE_ADDRESS => Err(CloudError::settings(CANNOT_BE_UNDONE)),
        other => Err(not_made(PROVIDER_TITLE, other)),
    }
}

/// Sends an authenticated HTTP request to an Azure ARM or Storage endpoint, returning up to
/// `max_body_bytes` bytes (or the full response body when `None`).
#[allow(clippy::too_many_arguments)]
pub async fn send_azure_http(
    clouds: &Clouds,
    token: &str,
    secret: &str,
    method: Method,
    url: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&[u8]>,
    step: &str,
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
        let secrets = [secret, token];
        let error = CloudError::from_status(String::new(), status, scrub(&text, &secrets));
        let message = arm_message(&error);
        let detail = if message.is_empty() {
            text.chars().take(500).collect()
        } else {
            message
        };
        return Err(explain_expired_secret(CloudError {
            message: scrub(
                &format!("{PROVIDER_TITLE} {step} failed with HTTP {status}: {detail}"),
                &secrets,
            ),
            ..error
        }));
    }
}

/// Sends an authenticated JSON request to Azure ARM.
#[allow(clippy::too_many_arguments)]
pub async fn send_azure_json(
    clouds: &Clouds,
    token: &str,
    secret: &str,
    method: Method,
    url: &str,
    body: Option<&Value>,
    step: &str,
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
    let bytes = send_azure_http(
        clouds,
        token,
        secret,
        method,
        url,
        &headers,
        payload.as_deref().map(str::as_bytes),
        step,
        None,
        safe_to_repeat,
    )
    .await?;
    Ok(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Lists all Azure subscriptions visible to the app (`(subscriptionId, displayName, state)`).
pub async fn list_azure_subscriptions(
    clouds: &Clouds,
    management: &str,
    token: &str,
    secret: &str,
) -> Result<Vec<(String, String, String)>, CloudError> {
    let mut url = format!("{management}/subscriptions?api-version=2022-12-01");
    let host_of = |raw: &str| {
        reqwest::Url::parse(raw).ok().and_then(|u| {
            u.host_str()
                .map(|h| (h.to_string(), u.port_or_known_default()))
        })
    };
    let management_host = host_of(management);
    let mut out = Vec::new();
    for _ in 0..50 {
        let answer = send_azure_json(
            clouds,
            token,
            secret,
            Method::GET,
            &url,
            None,
            "subscriptions request",
            true,
        )
        .await?;
        for item in answer
            .get("value")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            let id = text_at(item.get("subscriptionId"));
            if !id.is_empty() {
                out.push((
                    id,
                    text_at(item.get("displayName")),
                    text_at(item.get("state")),
                ));
            }
        }
        let next = text_at(answer.get("nextLink"));
        if next.is_empty() || next == url || host_of(&next) != management_host {
            break;
        }
        url = next;
    }
    Ok(out)
}

/// Runs a paginated Azure Resource Graph query across `subscription_ids`, returning
/// `(rows, is_complete)`.
pub async fn query_azure_resource_graph(
    clouds: &Clouds,
    management: &str,
    token: &str,
    secret: &str,
    subscription_ids: &[String],
    query: &str,
) -> Result<(Vec<Value>, bool), CloudError> {
    let url =
        format!("{management}/providers/Microsoft.ResourceGraph/resources?api-version=2022-10-01");
    let mut rows = Vec::new();
    let mut skip_token = String::new();
    for _ in 0..20 {
        let mut options = json!({ "$top": 1000, "resultFormat": "objectArray" });
        if !skip_token.is_empty() {
            options["$skipToken"] = Value::from(skip_token.as_str());
        }
        let body = json!({
            "subscriptions": subscription_ids,
            "query": query,
            "options": options,
        });
        let answer = send_azure_json(
            clouds,
            token,
            secret,
            Method::POST,
            &url,
            Some(&body),
            "resource graph query",
            true,
        )
        .await?;
        for row in answer
            .get("data")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            rows.push(if row.is_object() {
                row.clone()
            } else {
                json!({})
            });
        }
        let next = text_at(answer.get("$skipToken"));
        if next.is_empty() || next == skip_token {
            return Ok((rows, true));
        }
        skip_token = next;
    }
    Ok((rows, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use crate::cloud_savings::target::Target;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::any;
    use axum::Router;
    use parking_lot::Mutex;
    use std::collections::VecDeque;
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    type AnyResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    type MockResponse = (StatusCode, Vec<(&'static str, &'static str)>, String);

    #[derive(Default)]
    struct AzMock {
        responses: Mutex<VecDeque<MockResponse>>,
    }

    impl AzMock {
        fn push(&self, status: StatusCode, hdrs: Vec<(&'static str, &'static str)>, body: &str) {
            self.responses
                .lock()
                .push_back((status, hdrs, body.to_string()));
        }
    }

    async fn start_az_mock(mock: Arc<AzMock>) -> AnyResult<(String, tokio::task::JoinHandle<()>)> {
        let app = Router::new()
            .fallback(any(|State(m): State<Arc<AzMock>>| async move {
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

    fn az_settings() -> ConnectionSettings {
        ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "azure".to_string(),
            config: serde_json::Map::from_iter([
                ("tenantId".to_string(), json!("contoso.onmicrosoft.com")),
                (
                    "clientId".to_string(),
                    json!("0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0"),
                ),
            ]),
            secrets: serde_json::Map::from_iter([(
                "clientSecret".to_string(),
                json!("azure-client-secret-999"),
            )]),
        }
    }

    fn az_target(target_type: &str, name: &str, arm_id: &str) -> Target {
        Target {
            provider: "azure".to_string(),
            target_type: target_type.to_string(),
            id: name.to_string(),
            location: String::new(),
            account: "11111111-2222-3333-4444-555555555555".to_string(),
            resource_group: Some("rg-prod".to_string()),
            arm_id: Some(arm_id.to_string()),
            gcp_scope: None,
        }
    }

    #[tokio::test]
    async fn azure_arm_http_pagination_and_savings_actions_cover_full_lifecycle() -> AnyResult {
        let mock = Arc::new(AzMock::default());
        let (base, srv) = start_az_mock(mock.clone()).await?;
        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIA".to_string(),
                secret_access_key: "sec".to_string(),
                session_token: None,
            },
        )
        .map_err(|e| e.to_string())?;
        let settings = az_settings();

        // 1. Entra token failure (AADSTS7000222 expired secret) + bad tenant/client validation
        mock.push(
            StatusCode::UNAUTHORIZED,
            vec![],
            r#"{"error_description":"AADSTS7000222: secret azure-client-secret-999 expired"}"#,
        );
        let tok_err = sign_in(&clouds, &settings, false).await;
        assert!(matches!(
            tok_err,
            Err(CloudError {
                kind: FailureKind::Authentication,
                ..
            })
        ));

        let mut bad_tenant = settings.clone();
        bad_tenant
            .config
            .insert("tenantId".to_string(), json!("bad-tenant"));
        assert!(
            arm_request(&clouds, &bad_tenant, Method::GET, "/x", None, None, "t")
                .await
                .is_err()
        );
        let mut bad_client = settings.clone();
        bad_client
            .config
            .insert("clientId".to_string(), json!("not-a-guid"));
        assert!(
            arm_request(&clouds, &bad_client, Method::GET, "/x", None, None, "t")
                .await
                .is_err()
        );

        // 2. Successful Entra sign-in (cached) + arm_request 429 retry + 412 non-retry
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"access_token":"az-tok-1","expires_in":3600}"#,
        );
        mock.push(
            StatusCode::TOO_MANY_REQUESTS,
            vec![("retry-after", "0")],
            r#"{"error":{"message":"slow down"}}"#,
        );
        mock.push(StatusCode::OK, vec![], r#"{"id":"/subscriptions/sub-1"}"#);
        let arm_ok = arm_request(
            &clouds,
            &settings,
            Method::GET,
            "/subscriptions/sub-1",
            None,
            Some("etag-1"),
            "read sub",
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(arm_ok["id"], json!("/subscriptions/sub-1"));

        mock.push(
            StatusCode::PRECONDITION_FAILED,
            vec![],
            r#"{"error":{"message":"etag mismatch"}}"#,
        );
        assert!(arm_request(
            &clouds,
            &settings,
            Method::PUT,
            "/subscriptions/sub-1",
            Some(&json!({})),
            Some("etag-old"),
            "write sub"
        )
        .await
        .is_err());

        // 3. send_azure_http streaming cap + list_azure_subscriptions (2 pages + cross-host stop) + query_azure_resource_graph (2 pages)
        mock.push(StatusCode::OK, vec![], "0123456789");
        let capped = send_azure_http(
            &clouds,
            "az-tok-1",
            "azure-client-secret-999",
            Method::GET,
            &format!("{base}/azure/blob"),
            &[("x-ms-version", "2020-10-02")],
            None,
            "read blob",
            Some(4),
            true,
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(capped, b"0123");

        let mgmt = clouds.endpoints.azure_management(false);
        mock.push(
            StatusCode::OK,
            vec![],
            &json!({
                "value": [{"subscriptionId": "sub-1", "displayName": "Prod", "state": "Enabled"}],
                "nextLink": format!("{mgmt}/subscriptions?page=2")
            })
            .to_string(),
        );
        mock.push(
            StatusCode::OK,
            vec![],
            &json!({
                "value": [{"subscriptionId": "sub-2", "displayName": "Dev", "state": "Enabled"}],
                "nextLink": "https://evil.example/steal-token"
            })
            .to_string(),
        );
        let subs = list_azure_subscriptions(&clouds, &mgmt, "az-tok-1", "sec")
            .await
            .map_err(|e| e.message)?;
        assert_eq!(subs.len(), 2);

        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"data":[{"id":"r1"}],"$skipToken":"tok-2"}"#,
        );
        mock.push(StatusCode::OK, vec![], r#"{"data":[{"id":"r2"}]}"#);
        let (rows, complete) = query_azure_resource_graph(
            &clouds,
            &mgmt,
            "az-tok-1",
            "sec",
            &["sub-1".to_string()],
            "Resources | project id",
        )
        .await
        .map_err(|e| e.message)?;
        assert!(complete);
        assert_eq!(rows.len(), 2);

        // 4. apply + undo across VM StopInstance/StartInstance, ResizeInstance, DeleteVolume, DeleteSnapshot, ReleaseAddress
        let empty = serde_json::Map::new();
        let vm_arm = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg-prod/providers/Microsoft.Compute/virtualMachines/web-01";
        let t_vm = az_target(TYPE_INSTANCE, "web-01", vm_arm);
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"hardwareProfile":{"vmSize":"Standard_D2s_v3"},"instanceView":{"statuses":[{"code":"PowerState/running"}]}}}"#,
        );
        mock.push(StatusCode::ACCEPTED, vec![], "");
        let run_stop = Run {
            action_id: "az-act-1",
            kind: STOP_INSTANCE,
            target: &t_vm,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        let stopped = apply(&clouds, &settings, &run_stop)
            .await
            .map_err(|e| e.message)?;
        assert!(stopped.done && stopped.changed);

        // Undo StopInstance -> Start
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"instanceView":{"statuses":[{"code":"PowerState/deallocated"}]}}}"#,
        );
        mock.push(StatusCode::ACCEPTED, vec![], "");
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"instanceView":{"statuses":[{"code":"PowerState/running"}]}}}"#,
        );
        let started = undo(&clouds, &settings, &run_stop)
            .await
            .map_err(|e| e.message)?;
        assert!(started.done && started.changed);

        // ResizeInstance -> PATCH vmSize + Undo back
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"hardwareProfile":{"vmSize":"Standard_D4s_v3"}}}"#,
        );
        mock.push(StatusCode::OK, vec![], "{}");
        let run_resize = Run {
            action_id: "az-act-2",
            kind: RESIZE_INSTANCE,
            target: &t_vm,
            to: Some("Standard_D2s_v3"),
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        let resized = apply(&clouds, &settings, &run_resize)
            .await
            .map_err(|e| e.message)?;
        assert!(resized.done && resized.changed);

        // DeleteVolume (unattached, no snapshot) + DeleteSnapshot + ReleaseAddress (unassociated) + CANNOT_BE_UNDONE
        let disk_arm = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg-prod/providers/Microsoft.Compute/disks/old-disk";
        let t_disk = az_target(TYPE_VOLUME, "old-disk", disk_arm);
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"location":"eastus","sku":{"name":"Premium_LRS"},"properties":{"diskState":"Unattached","diskSizeGB":64}}"#,
        );
        mock.push(StatusCode::OK, vec![], "");
        let run_disk = Run {
            action_id: "az-act-3",
            kind: DELETE_VOLUME,
            target: &t_disk,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings, &run_disk).await.is_ok());

        let snap_arm = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg-prod/providers/Microsoft.Compute/snapshots/old-snap";
        let t_snap = az_target(TYPE_SNAPSHOT, "old-snap", snap_arm);
        mock.push(StatusCode::OK, vec![], "");
        let run_snap = Run {
            action_id: "az-act-4",
            kind: DELETE_SNAPSHOT,
            target: &t_snap,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings, &run_snap).await.is_ok());
        assert!(undo(&clouds, &settings, &run_snap).await.is_err());

        let ip_arm = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg-prod/providers/Microsoft.Network/publicIPAddresses/unused-ip";
        let t_ip = az_target(TYPE_ADDRESS, "unused-ip", ip_arm);
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"ipAddress":"20.1.2.3"}}"#,
        );
        mock.push(StatusCode::OK, vec![], "");
        let run_ip = Run {
            action_id: "az-act-5",
            kind: RELEASE_ADDRESS,
            target: &t_ip,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings, &run_ip).await.is_ok());
        assert!(undo(&clouds, &settings, &run_ip).await.is_err());

        // Unsupported kind -> not_made
        let run_bad = Run {
            action_id: "az-act-6",
            kind: "NotSupported",
            target: &t_vm,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings, &run_bad).await.is_err());
        assert!(undo(&clouds, &settings, &run_bad).await.is_err());

        // 7. open() validation refusals: bad tenant, bad clientId, missing secret, bad cloud, bad armId, wrong sub
        let mut bad_cfg = settings.clone();
        bad_cfg
            .config
            .insert("tenantId".into(), json!("bad-tenant"));
        assert!(apply(&clouds, &bad_cfg, &run_ip).await.is_err());
        let mut bad_cid = settings.clone();
        bad_cid
            .config
            .insert("clientId".into(), json!("not-a-guid"));
        assert!(apply(&clouds, &bad_cid, &run_ip).await.is_err());
        let mut no_sec = settings.clone();
        no_sec.secrets.clear();
        assert!(apply(&clouds, &no_sec, &run_ip).await.is_err());
        let mut bad_cloud = settings.clone();
        bad_cloud.config.insert("cloud".into(), json!("china"));
        assert!(apply(&clouds, &bad_cloud, &run_ip).await.is_err());
        let mut wrong_sub = settings.clone();
        wrong_sub.config.insert(
            "subscriptionIds".into(),
            json!("99999999-9999-9999-9999-999999999999"),
        );
        assert!(apply(&clouds, &wrong_sub, &run_ip).await.is_err());

        // 8. StopInstance / StartInstance / ResizeInstance edge cases
        let run_stop = Run {
            action_id: "az-stop-2",
            kind: STOP_INSTANCE,
            target: &t_vm,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        mock.push(StatusCode::OK, vec![], r#"{"properties":{"hardwareProfile":{"vmSize":"Standard_D2s_v3"},"instanceView":{"statuses":[{"code":"PowerState/deallocated"}]}}}"#);
        let dealloc = apply(&clouds, &settings, &run_stop)
            .await
            .map_err(|e| e.message)?;
        assert!(dealloc.done && !dealloc.changed);
        mock.push(StatusCode::NOT_FOUND, vec![], r#"{}"#);
        assert!(apply(&clouds, &settings, &run_stop).await.is_err());
        // Undo StopInstance: already running, deallocating (waiting), deallocated -> start
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"instanceView":{"statuses":[{"code":"PowerState/running"}]}}}"#,
        );
        let up = undo(&clouds, &settings, &run_stop)
            .await
            .map_err(|e| e.message)?;
        assert!(up.done && !up.changed);
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"instanceView":{"statuses":[{"code":"PowerState/deallocating"}]}}}"#,
        );
        let wait_dealloc = undo(&clouds, &settings, &run_stop)
            .await
            .map_err(|e| e.message)?;
        assert!(!wait_dealloc.done);
        // A start under way, one that ran, and one that Azure found no room for.
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"instanceView":{"statuses":[{"code":"PowerState/deallocated"}]}}}"#,
        );
        mock.push(StatusCode::ACCEPTED, vec![], "");
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"instanceView":{"statuses":[{"code":"PowerState/starting"}]}}}"#,
        );
        let starting = undo(&clouds, &settings, &run_stop)
            .await
            .map_err(|e| e.message)?;
        assert!(!starting.done);
        let run_started = Run {
            progress: &starting.progress,
            ..run_stop
        };
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"instanceView":{"statuses":[{"code":"PowerState/running"}]}}}"#,
        );
        let runs = undo(&clouds, &settings, &run_started)
            .await
            .map_err(|e| e.message)?;
        assert!(runs.done && runs.changed);
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"instanceView":{"statuses":[{"code":"ProvisioningState/failed/AllocationFailed","message":"Allocation failed."},{"code":"PowerState/deallocated"}]}}}"#,
        );
        let no_room = undo(&clouds, &settings, &run_started).await;
        assert!(matches!(
            no_room,
            Err(CloudError { kind: FailureKind::Unavailable, ref message, .. })
                if message.ends_with("but it does not run: Allocation failed.")
        ));
        // ResizeInstance: already size + 400 bad size + 409 ScopeLocked
        let run_res = Run {
            action_id: "az-res-2",
            kind: RESIZE_INSTANCE,
            target: &t_vm,
            to: Some("Standard_B2s"),
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"hardwareProfile":{"vmSize":"Standard_B2s"}}}"#,
        );
        let same_size = apply(&clouds, &settings, &run_res)
            .await
            .map_err(|e| e.message)?;
        assert!(same_size.done && !same_size.changed);
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"hardwareProfile":{"vmSize":"Standard_D4s_v3"}}}"#,
        );
        mock.push(
            StatusCode::BAD_REQUEST,
            vec![],
            r#"{"error":{"message":"size not available"}}"#,
        );
        assert!(apply(&clouds, &settings, &run_res).await.is_err());
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"hardwareProfile":{"vmSize":"Standard_D4s_v3"}}}"#,
        );
        mock.push(
            StatusCode::CONFLICT,
            vec![],
            r#"{"error":{"code":"ScopeLocked","message":"scope(s) are locked"}}"#,
        );
        assert!(apply(&clouds, &settings, &run_res).await.is_err());

        // 9. DeleteVolume with final_snapshot=true: attached error, non-Unattached error, PUT snapshot -> wait InProgress -> Succeeded -> DELETE -> undo restore_disk (+ idempotent + no-snapshot refusal)
        let disk_arm = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg-prod/providers/Microsoft.Compute/disks/old-disk";
        let t_disk = az_target(TYPE_VOLUME, "old-disk", disk_arm);
        let run_disk_snap = Run {
            action_id: "az-disk-snap",
            kind: DELETE_VOLUME,
            target: &t_disk,
            to: None,
            final_snapshot: true,
            progress: &empty,
            applied: &empty,
        };
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"managedBy":"/subscriptions/s/vms/vm1","properties":{"diskState":"Attached"}}"#,
        );
        assert!(apply(&clouds, &settings, &run_disk_snap).await.is_err());
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"diskState":"Reserved"}}"#,
        );
        assert!(apply(&clouds, &settings, &run_disk_snap).await.is_err());
        mock.push(StatusCode::NOT_FOUND, vec![], r#"{}"#);
        let disk_gone = apply(&clouds, &settings, &run_disk_snap)
            .await
            .map_err(|e| e.message)?;
        assert!(disk_gone.done && !disk_gone.changed);

        mock.push(StatusCode::OK, vec![], r#"{"location":"eastus","sku":{"name":"Premium_LRS"},"zones":["1"],"tags":{"env":"prod"},"properties":{"diskState":"Unattached","diskSizeGB":128}}"#);
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"provisioningState":"Creating"}}"#,
        );
        let ad1 = apply(&clouds, &settings, &run_disk_snap)
            .await
            .map_err(|e| e.message)?;
        assert!(!ad1.done);
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"provisioningState":"Updating"}}"#,
        );
        let ad2 = apply(
            &clouds,
            &settings,
            &Run {
                progress: &ad1.progress,
                ..run_disk_snap
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(!ad2.done);
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"provisioningState":"Succeeded"}}"#,
        );
        mock.push(StatusCode::OK, vec![], "");
        let ad3 = apply(
            &clouds,
            &settings,
            &Run {
                progress: &ad2.progress,
                ..run_disk_snap
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(ad3.done && ad3.changed);

        // Undo restore_disk + idempotency + no-snapshot refusal
        mock.push(StatusCode::OK, vec![], r#"{"id":"restored"}"#);
        let restored = undo(
            &clouds,
            &settings,
            &Run {
                applied: &ad3.progress,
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
                applied: &ad3.progress,
                ..run_disk_snap
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(idemp.done && !idemp.changed);
        assert!(undo(&clouds, &settings, &run_disk_snap).await.is_err());

        // 10. ReleaseAddress associated with NIC + 404 + DeleteSnapshot 404
        mock.push(StatusCode::OK, vec![], r#"{"properties":{"ipAddress":"20.1.2.3","ipConfiguration":{"id":"/subscriptions/s/resourceGroups/rg/providers/Microsoft.Network/networkInterfaces/web-nic/ipConfigurations/ipconfig1"}}}"#);
        assert!(apply(&clouds, &settings, &run_ip).await.is_err());
        mock.push(StatusCode::NOT_FOUND, vec![], r#"{}"#);
        let ip_gone = apply(&clouds, &settings, &run_ip)
            .await
            .map_err(|e| e.message)?;
        assert!(ip_gone.done && !ip_gone.changed);

        let snap_arm = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg-prod/providers/Microsoft.Compute/snapshots/old-snap";
        let t_snap = az_target(TYPE_SNAPSHOT, "old-snap", snap_arm);
        mock.push(StatusCode::NOT_FOUND, vec![], r#"{}"#);
        let snap_gone = apply(
            &clouds,
            &settings,
            &Run {
                action_id: "az-snap-2",
                kind: DELETE_SNAPSHOT,
                target: &t_snap,
                to: None,
                final_snapshot: false,
                progress: &empty,
                applied: &empty,
            },
        )
        .await
        .map_err(|e| e.message)?;
        assert!(snap_gone.done && !snap_gone.changed);

        srv.abort();
        Ok(())
    }

    #[test]
    fn tenants_and_resource_ids_are_checked() {
        assert!(is_tenant("0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0"));
        assert!(is_tenant("contoso.onmicrosoft.com"));
        assert!(!is_tenant("contoso"));
        assert!(!is_tenant("../x.com"));
        assert!(is_resource_id(
            "/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm"
        ));
        assert!(!is_resource_id("/subscriptions/x/../y"));
        assert!(!is_resource_id("https://evil.example/subscriptions/x"));
    }

    #[test]
    fn a_lock_is_read_from_azures_words() {
        let conflict = |body: &str| CloudError::from_status("", 409, body.to_string());
        assert!(is_locked(&conflict(
            r#"{"error":{"code":"ScopeLocked","message":"The scope cannot perform delete operation because following scope(s) are locked: '/subscriptions/x'."}}"#
        )));
        assert!(!is_locked(&conflict(
            r#"{"error":{"code":"OperationNotAllowed","message":"Disk is attached to VM web-01."}}"#
        )));
        assert!(!is_locked(&CloudError::from_status(
            "",
            400,
            "is locked".to_string()
        )));
    }

    #[test]
    fn a_refused_resize_names_the_setting_that_grants_it() {
        let refused = CloudError::from_status("", 403, String::new());
        assert_eq!(
            explain(refused.clone(), "VM web-01", VM_WRITE).message,
            "Azure refused Microsoft.Compute/virtualMachines/write on VM web-01: the app may not do it. Set the connection's Savings actions to \"Stop, start, clean up and resize\", and run its setup command again."
        );
        assert!(explain(refused, "disk old", DISK_DELETE).message.ends_with(
            "Set the connection's Savings actions to on, and run its setup command again."
        ));
        assert_eq!(
            name_of(
                "/subscriptions/s/resourceGroups/rg/providers/Microsoft.Compute/snapshots/snap-1"
            ),
            "snap-1"
        );
    }

    #[test]
    fn an_expired_secret_is_said_as_such() {
        let error = CloudError::from_status(
            "Microsoft Entra ID did not sign the app in".to_string(),
            401,
            "AADSTS7000222: The provided client secret keys are expired.".to_string(),
        );
        assert_eq!(
            explain_expired_secret(error).message,
            "The app's client secret has expired. Run the setup command again and paste what it prints."
        );
    }

    #[tokio::test]
    async fn azure_coverage_push_error_paths_retries_and_edge_cases() -> AnyResult {
        // Pure helpers & error explanation paths
        let e401 = CloudError::from_status("auth failed", 401, "AADSTS7000222 expired".into());
        assert_eq!(
            explain(e401, "VM x", VM_READ).kind,
            FailureKind::Authentication
        );
        let e404 = CloudError::from_status("missing", 404, String::new());
        assert_eq!(explain(e404, "VM x", VM_READ).kind, FailureKind::Settings);
        let e409 =
            CloudError::from_status("busy", 409, r#"{"error":{"message":"in progress"}}"#.into());
        assert_eq!(explain(e409, "VM x", VM_READ).kind, FailureKind::Other);
        let e500 = CloudError::from_status("boom", 500, String::new());
        assert_eq!(explain(e500, "VM x", VM_READ).status, Some(500));

        let mock = Arc::new(AzMock::default());
        let (base, srv) = start_az_mock(mock.clone()).await?;
        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "sec".into(),
                session_token: None,
            },
        )
        .map_err(|e| e.to_string())?;
        let dead_clouds = Clouds::local(
            "http://127.0.0.1:1",
            AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "sec".into(),
                session_token: None,
            },
        )
        .map_err(|e| e.to_string())?;

        // 1. arm_request validation errors, retries, 412 non-retry, empty/non-JSON 200, usgov, unreachable
        let settings = az_settings();
        let mut bad_t = settings.clone();
        bad_t.config.insert("tenantId".into(), json!("bad"));
        assert!(
            arm_request(&clouds, &bad_t, Method::GET, "/x", None, None, "s")
                .await
                .is_err()
        );
        let mut bad_c = settings.clone();
        bad_c.config.insert("clientId".into(), json!("bad"));
        assert!(
            arm_request(&clouds, &bad_c, Method::GET, "/x", None, None, "s")
                .await
                .is_err()
        );
        let mut no_s = settings.clone();
        no_s.secrets.clear();
        assert!(
            arm_request(&clouds, &no_s, Method::GET, "/x", None, None, "s")
                .await
                .is_err()
        );
        let mut bad_cl = settings.clone();
        bad_cl.config.insert("cloud".into(), json!("moon"));
        assert!(
            arm_request(&clouds, &bad_cl, Method::GET, "/x", None, None, "s")
                .await
                .is_err()
        );

        // sign_in 400/401, empty token, unreachable
        mock.push(
            StatusCode::BAD_REQUEST,
            vec![],
            r#"{"error_description":"AADSTS7000222: secret expired\nline2"}"#,
        );
        assert!(
            arm_request(&clouds, &settings, Method::GET, "/x", None, None, "s")
                .await
                .is_err()
        );
        mock.push(StatusCode::OK, vec![], r#"{"access_token":""}"#);
        assert!(
            arm_request(&clouds, &settings, Method::GET, "/x", None, None, "s")
                .await
                .is_err()
        );
        assert!(
            arm_request(&dead_clouds, &settings, Method::GET, "/x", None, None, "s")
                .await
                .is_err()
        );

        // Valid sign_in with string expires_in, then arm_request: 200 empty, 200 non-JSON, 503 retry -> 200, 412 non-retry, 403 error, POST w/ If-Match & body
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"access_token":"az-tok-cov","expires_in":"3600"}"#,
        );
        mock.push(StatusCode::OK, vec![], "   ");
        assert!(arm_request(
            &clouds,
            &settings,
            Method::GET,
            "/empty",
            None,
            None,
            "empty"
        )
        .await
        .is_ok());
        mock.push(StatusCode::OK, vec![], "not json");
        assert!(
            arm_request(&clouds, &settings, Method::GET, "/raw", None, None, "raw")
                .await
                .is_ok()
        );
        mock.push(StatusCode::SERVICE_UNAVAILABLE, vec![], "busy");
        mock.push(StatusCode::OK, vec![], r#"{"ok":true}"#);
        assert!(arm_request(
            &clouds,
            &settings,
            Method::PUT,
            "/put",
            Some(&json!({"a":1})),
            Some("etag-1"),
            "put"
        )
        .await
        .is_ok());
        mock.push(
            StatusCode::PRECONDITION_FAILED,
            vec![],
            r#"{"error":{"message":"stale etag"}}"#,
        );
        assert!(arm_request(
            &clouds,
            &settings,
            Method::PUT,
            "/put",
            Some(&json!({"a":1})),
            Some("etag-1"),
            "put"
        )
        .await
        .is_err());
        mock.push(StatusCode::FORBIDDEN, vec![], "plain denied");
        assert!(arm_request(
            &clouds,
            &settings,
            Method::POST,
            "/post",
            None,
            None,
            "post"
        )
        .await
        .is_err());

        // arm_request unreachable after cached token (GET retries & POST fails fast)
        let cached_dead = dead_clouds.clone();
        cached_dead.keep_token(
            format!("azure|{}|{}", settings.project_id, settings.connection_id),
            "cached-tok",
            3600,
        );
        assert!(
            arm_request(&cached_dead, &settings, Method::GET, "/x", None, None, "s")
                .await
                .is_err()
        );
        assert!(
            arm_request(&cached_dead, &settings, Method::POST, "/x", None, None, "s")
                .await
                .is_err()
        );

        // 2. send_azure_http & send_azure_json: max_body_bytes cap, POST empty body, Retry-After 429 retry, 503 retry, 403 plain text, unreachable
        mock.push(StatusCode::OK, vec![], "0123456789");
        let capped = send_azure_http(
            &clouds,
            "az-tok-cov",
            "sec",
            Method::GET,
            &format!("{base}/cap"),
            &[("x-test", "1")],
            None,
            "cap",
            Some(4),
            true,
        )
        .await;
        assert_eq!(capped.ok().as_deref(), Some(b"0123".as_slice()));

        mock.push(
            StatusCode::TOO_MANY_REQUESTS,
            vec![("retry-after", "0")],
            "slow",
        );
        mock.push(StatusCode::SERVICE_UNAVAILABLE, vec![], "busy");
        mock.push(StatusCode::OK, vec![], r#"{"done":true}"#);
        let j = send_azure_json(
            &clouds,
            "az-tok-cov",
            "sec",
            Method::POST,
            &format!("{base}/json"),
            Some(&json!({"k":"v"})),
            "json",
            true,
        )
        .await;
        assert!(j.is_ok());

        mock.push(StatusCode::OK, vec![], "   ");
        assert!(send_azure_http(
            &clouds,
            "az-tok-cov",
            "sec",
            Method::POST,
            &format!("{base}/post0"),
            &[],
            None,
            "p0",
            None,
            false
        )
        .await
        .is_ok());
        mock.push(StatusCode::FORBIDDEN, vec![], "raw denied body");
        assert!(send_azure_http(
            &clouds,
            "az-tok-cov",
            "sec",
            Method::GET,
            &format!("{base}/403"),
            &[],
            None,
            "403",
            None,
            false
        )
        .await
        .is_err());
        assert!(send_azure_http(
            &dead_clouds,
            "az-tok-cov",
            "sec",
            Method::GET,
            "http://127.0.0.1:1/x",
            &[],
            None,
            "dead",
            None,
            true
        )
        .await
        .is_err());
        assert!(send_azure_http(
            &dead_clouds,
            "az-tok-cov",
            "sec",
            Method::POST,
            "http://127.0.0.1:1/x",
            &[],
            Some(b"{}"),
            "dead",
            None,
            false
        )
        .await
        .is_err());

        // 3. Action edge cases: expect_type mismatch, stopped (still allocated) VM, read_vm 403, vm_action 403, start_vm 404/403, delete_disk/restore_disk/delete_snapshot/release_public_ip errors
        let empty = Map::new();
        let vm_arm = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg-prod/providers/Microsoft.Compute/virtualMachines/web-1";
        let t_vm = az_target(TYPE_INSTANCE, "web-1", vm_arm);
        let disk_arm = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg-prod/providers/Microsoft.Compute/disks/d1";
        let t_disk = az_target(TYPE_VOLUME, "d1", disk_arm);
        let snap_arm = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg-prod/providers/Microsoft.Compute/snapshots/s1";
        let t_snap = az_target(TYPE_SNAPSHOT, "s1", snap_arm);
        let ip_arm = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/rg-prod/providers/Microsoft.Network/publicIPAddresses/ip1";
        let t_ip = az_target(TYPE_ADDRESS, "ip1", ip_arm);

        // expect_type mismatch
        let run_mis = Run {
            action_id: "m1",
            kind: DELETE_VOLUME,
            target: &t_vm,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(apply(&clouds, &settings, &run_mis).await.is_err());

        // stop_vm when power_state == "stopped" (allocated), read_vm 403, vm_action 403
        let run_stop = Run {
            action_id: "s1",
            kind: STOP_INSTANCE,
            target: &t_vm,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"instanceView":{"statuses":[{"code":"PowerState/stopped"}]}}}"#,
        );
        mock.push(StatusCode::ACCEPTED, vec![], "");
        assert!(apply(&clouds, &settings, &run_stop)
            .await
            .is_ok_and(|r| r.summary.contains("still allocated")));
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_stop).await.is_err());
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"instanceView":{"statuses":[{"code":"PowerState/running"}]}}}"#,
        );
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_stop).await.is_err());
        // start_vm 404 & 403
        mock.push(StatusCode::NOT_FOUND, vec![], "{}");
        assert!(undo(&clouds, &settings, &run_stop).await.is_err());
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"instanceView":{"statuses":[{"code":"PowerState/deallocated"}]}}}"#,
        );
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(undo(&clouds, &settings, &run_stop).await.is_err());
        // undo resize_vm (missing previous + 404 VM + success)
        let run_resize = Run {
            action_id: "r1",
            kind: RESIZE_INSTANCE,
            target: &t_vm,
            to: Some("Standard_D2s_v5"),
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(undo(&clouds, &settings, &run_resize).await.is_err());
        let mut applied_prev = Map::new();
        applied_prev.insert("previous".into(), json!("Standard_D4s_v5"));
        let run_resize_undo = Run {
            applied: &applied_prev,
            ..run_resize
        };
        mock.push(StatusCode::NOT_FOUND, vec![], "{}");
        assert!(undo(&clouds, &settings, &run_resize_undo).await.is_err());
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"hardwareProfile":{"vmSize":""}}}"#,
        );
        mock.push(
            StatusCode::BAD_REQUEST,
            vec![],
            r#"{"error":{"message":"bad sku"}}"#,
        );
        assert!(undo(&clouds, &settings, &run_resize_undo).await.is_err());

        // delete_disk: GET 403, PUT snapshot 403, wait-snapshot 404/403/Failed, DELETE 404/409-attached/403
        let run_disk = Run {
            action_id: "d1",
            kind: DELETE_VOLUME,
            target: &t_disk,
            to: None,
            final_snapshot: true,
            progress: &empty,
            applied: &empty,
        };
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_disk).await.is_err());
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"location":"eastus","properties":{"diskState":"Unattached"}}"#,
        );
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_disk).await.is_err());
        let mut p_wait = Map::new();
        p_wait.insert("step".into(), json!("wait-snapshot"));
        p_wait.insert("snapshotId".into(), json!(snap_arm));
        let run_wait = Run {
            progress: &p_wait,
            ..run_disk
        };
        mock.push(StatusCode::NOT_FOUND, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_wait).await.is_err());
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_wait).await.is_err());
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"provisioningState":"Failed"}}"#,
        );
        assert!(apply(&clouds, &settings, &run_wait).await.is_err());

        let mut p_del = Map::new();
        p_del.insert("step".into(), json!("delete"));
        let run_del = Run {
            progress: &p_del,
            ..run_disk
        };
        mock.push(StatusCode::NOT_FOUND, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_del)
            .await
            .is_ok_and(|r| !r.changed));
        mock.push(
            StatusCode::CONFLICT,
            vec![],
            r#"{"error":{"message":"Disk is attached"}}"#,
        );
        assert!(apply(&clouds, &settings, &run_del).await.is_err());
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_del).await.is_err());

        // restore_disk: empty location + PUT 403 + success
        let mut applied_snap = Map::new();
        applied_snap.insert("snapshotId".into(), json!(snap_arm));
        applied_snap.insert("disk".into(), json!({"location": ""}));
        let run_restore = Run {
            applied: &applied_snap,
            ..run_disk
        };
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(undo(&clouds, &settings, &run_restore).await.is_err());
        mock.push(StatusCode::OK, vec![], "{}");
        assert!(undo(&clouds, &settings, &run_restore)
            .await
            .is_ok_and(|r| r.summary.contains("its location")));

        // delete_snapshot GET 403 & DELETE 403
        let run_snap = Run {
            action_id: "sn1",
            kind: DELETE_SNAPSHOT,
            target: &t_snap,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_snap).await.is_err());
        mock.push(StatusCode::OK, vec![], "{}");
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_snap).await.is_err());

        // release_public_ip: GET 403, natGateway holder, empty ipAddress + DELETE 403
        let run_ip = Run {
            action_id: "ip1",
            kind: RELEASE_ADDRESS,
            target: &t_ip,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_ip).await.is_err());
        mock.push(
            StatusCode::OK,
            vec![],
            r#"{"properties":{"natGateway":{"id":"/subscriptions/s/natGateways/nat-1"}}}"#,
        );
        assert!(apply(&clouds, &settings, &run_ip).await.is_err());
        mock.push(StatusCode::OK, vec![], r#"{"properties":{}}"#);
        mock.push(StatusCode::FORBIDDEN, vec![], "{}");
        assert!(apply(&clouds, &settings, &run_ip).await.is_err());

        // request() unreachable retry path via cached_dead
        assert!(apply(&cached_dead, &settings, &run_ip).await.is_err());
        // request() 503 retry -> 200
        mock.push(StatusCode::SERVICE_UNAVAILABLE, vec![], "busy");
        mock.push(StatusCode::OK, vec![], r#"{"properties":{}}"#);
        mock.push(StatusCode::OK, vec![], "");
        assert!(apply(&clouds, &settings, &run_ip).await.is_ok());

        srv.abort();
        Ok(())
    }
}
