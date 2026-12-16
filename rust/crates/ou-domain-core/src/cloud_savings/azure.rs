//! Azure: a VM deallocated, the one stop Azure stops billing for, and started again (Node's
//! `Cloud/AzureSavingsActions.ts`), through Resource Manager with the connection's app.

use super::cloud::{
    capitalized, scrub, split_list, CloudError, ConnectionSettings, Endpoints, FailureKind,
    StepOutcome,
};
use super::clouds::{not_ported, Clouds, Run, KIND_STOP_INSTANCE};
use super::target::{AZURE, TYPE_ADDRESS, TYPE_INSTANCE, TYPE_SNAPSHOT, TYPE_VOLUME};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::Value;

const PROVIDER_TITLE: &str = "Azure";
const COMPUTE_API_VERSION: &str = "2024-03-01";
const VM_READ: &str = "Microsoft.Compute/virtualMachines/read";
const VM_DEALLOCATE: &str = "Microsoft.Compute/virtualMachines/deallocate/action";
const VM_START: &str = "Microsoft.Compute/virtualMachines/start/action";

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

pub(crate) fn is_guid(value: &str) -> bool {
    uuid::Uuid::parse_str(value.trim()).is_ok() && value.trim().len() == 36
}

pub(crate) fn is_tenant(value: &str) -> bool {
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
fn is_resource_id(value: &str) -> bool {
    value.starts_with("/subscriptions/")
        && !value.contains("..")
        && !value.contains(['?', '#', '\\', ' '])
        && value.split('/').skip(1).all(|part| !part.is_empty())
}

/// Microsoft Entra refuses an expired client secret with AADSTS7000222.
fn explain_expired_secret(error: CloudError) -> CloudError {
    if format!("{} {}", error.body, error.message).contains("AADSTS7000222") {
        return CloudError {
            message: "The app's client secret has expired. Run the setup command again and paste what it prints.".to_string(),
            kind: FailureKind::Authentication,
            ..error
        };
    }
    error
}

/// A Resource Manager token for the connection's app, kept until a minute before it ends.
pub(crate) async fn sign_in(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    us_government: bool,
) -> Result<String, CloudError> {
    let tenant = settings.config_text("tenantId");
    let client_id = settings.config_text("clientId");
    let secret = settings.secret_text("clientSecret");
    let key = format!(
        "azure|{}|{tenant}|{client_id}|{us_government}",
        settings.connection_id
    );
    if let Some(token) = clouds.kept_token(&key) {
        return Ok(token);
    }
    let url = format!(
        "{}/{}/oauth2/v2.0/token",
        clouds.endpoints.azure_login(us_government),
        utf8_percent_encode(&tenant, NON_ALPHANUMERIC)
    );
    let form = format!(
        "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
        utf8_percent_encode(&client_id, NON_ALPHANUMERIC),
        utf8_percent_encode(&secret, NON_ALPHANUMERIC),
        utf8_percent_encode(Endpoints::azure_scope(us_government), NON_ALPHANUMERIC),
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
fn arm_message(error: &CloudError) -> String {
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
    match (error.kind, error.status) {
        (FailureKind::Authentication, _) => explain_expired_secret(error),
        (FailureKind::Permission, _) => CloudError {
            message: format!(
                "Azure refused {permission} on {what}: the app may not do it. Set the connection's Savings actions to on, and run its setup command again."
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

/// One Resource Manager request, sent again after a failure for now.
async fn request(
    clouds: &Clouds,
    call: &AzureCall,
    post: bool,
    url: &str,
    step: &str,
) -> Result<Value, CloudError> {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let builder = if post {
            clouds.http.post(url).body(Vec::<u8>::new())
        } else {
            clouds.http.get(url)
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
        let secrets = [call.secret.as_str(), call.token.as_str()];
        let error = CloudError::from_status(String::new(), status, scrub(&body, &secrets));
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

fn url_of(call: &AzureCall, path: &str) -> String {
    format!(
        "{}{path}?api-version={COMPUTE_API_VERSION}",
        call.management
    )
}

/// A VM's power state ("running", "deallocated", ...), or `None` when it is gone.
async fn read_vm(clouds: &Clouds, call: &AzureCall) -> Result<Option<String>, CloudError> {
    let url = format!("{}&$expand=instanceView", url_of(call, &call.arm_id));
    let vm = match request(clouds, call, false, &url, "VM request").await {
        Ok(vm) => vm,
        Err(error) if error.status == Some(404) => return Ok(None),
        Err(error) => return Err(explain(error, &call.what, VM_READ)),
    };
    let statuses = vm
        .get("properties")
        .and_then(|p| p.get("instanceView"))
        .and_then(|v| v.get("statuses"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for status in statuses {
        let code = status.get("code").and_then(Value::as_str).unwrap_or("");
        let lower = code.to_lowercase();
        if let Some(state) = lower.strip_prefix("powerstate/") {
            return Ok(Some(state.to_string()));
        }
    }
    Ok(Some(String::new()))
}

async fn vm_action(clouds: &Clouds, call: &AzureCall, deallocate: bool) -> Result<(), CloudError> {
    let action = if deallocate { "deallocate" } else { "start" };
    let url = url_of(call, &format!("{}/{action}", call.arm_id));
    request(
        clouds,
        call,
        true,
        &url,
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
    CloudError::settings(format!(
        "{} was not found: it may have been deleted.",
        capitalized(&call.what)
    ))
}

fn expect_instance(call: &AzureCall, run: &Run<'_>) -> Result<(), CloudError> {
    if run.target.target_type == TYPE_INSTANCE {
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
    let Some(state) = read_vm(clouds, call).await? else {
        return Err(vm_gone(call));
    };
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

async fn start_vm(
    clouds: &Clouds,
    call: &AzureCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let Some(state) = read_vm(clouds, call).await? else {
        return Err(vm_gone(call));
    };
    if state == "running" || state == "starting" {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!(
                "{} was already running; nothing changed.",
                capitalized(&call.what)
            ),
        ));
    }
    // A deallocate still under way: Azure refuses a start until it is done.
    if state == "deallocating" || state == "stopping" {
        return Ok(StepOutcome::waiting(
            run.progress,
            format!("Waiting for {} to deallocate.", call.what),
        ));
    }
    vm_action(clouds, call, false).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Started {} again.", call.what),
    ))
}

/// Makes one step of a change in Azure.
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
    stop_vm(clouds, &call, run).await
}

/// Takes one step of a change back in Azure.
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
    start_vm(clouds, &call, run).await
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
