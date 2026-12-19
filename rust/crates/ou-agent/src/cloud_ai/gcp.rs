//! The Google Cloud AI agent's side of Google Cloud (Node's `Executors/Cloud/GcpIdentity.ts` and
//! the whoami of `GcpOperations.ts`): its identity from the metadata server of where it runs
//! (Cloud Run, a Compute Engine VM, GKE with Workload Identity), and whether it may ask for a
//! token of its write service account.
//!
//! Every metadata request carries `Metadata-Flavor: Google`, and an answer is only believed when
//! it carries the same header back. Plain http to metadata.google.internal, never through a
//! proxy.

use super::http::{
    is_header_safe, parse_json_body, parse_json_object, read_string, CloudHttpMethod,
    CloudHttpResponse,
};
use super::run::{CloudCommandRun, CloudError, CloudSend};
use super::settings::{get_service_account_project, RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV};
use ou_resource_policy::cloud_catalog::{
    CloudWritePath, CloudWritePathProblem, CloudWritePathState,
};
use serde_json::Value;

pub const GCP_METADATA_BASE_URL: &str = "http://metadata.google.internal/computeMetadata/v1";
pub const IAM_CREDENTIALS_API: &str = "https://iamcredentials.googleapis.com/v1";
pub const IAM_API: &str = "https://iam.googleapis.com/v1";
pub const GCP_WRITE_TOKEN_LIFETIME_SECONDS: u32 = 900;
pub const GCP_CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";

/// What lets the agent's own account ask for the write account's token.
pub const GCP_GET_ACCESS_TOKEN_PERMISSION: &str = "iam.serviceAccounts.getAccessToken";

fn is_project_id(text: &str) -> bool {
    let characters: Vec<char> = text.chars().collect();
    (6..=30).contains(&characters.len())
        && characters.first().is_some_and(char::is_ascii_lowercase)
        && characters
            .last()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && characters
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
}

fn is_project_number(text: &str) -> bool {
    (1..=20).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// The error text of a Google API's error answer, short (`describeGoogleError`).
fn describe_google_error(response: &CloudHttpResponse) -> String {
    let json = parse_json_body(response);
    let message = json
        .as_ref()
        .and_then(|json| json.get("error"))
        .and_then(Value::as_object)
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str);
    match message {
        Some(message) if !message.is_empty() => {
            ou_resource_policy::core::utf16_prefix(message, 300).to_string()
        }
        _ => format!("HTTP {}", response.status),
    }
}

/// One answer of the metadata server, believed only when it says it is Google's (`read`).
async fn read_metadata(run: &CloudCommandRun, path: &str) -> Result<CloudHttpResponse, CloudError> {
    let response = run
        .send(CloudSend {
            method: CloudHttpMethod::Get,
            url: format!("{GCP_METADATA_BASE_URL}/{path}"),
            headers: vec![("Metadata-Flavor".to_string(), "Google".to_string())],
            body: None,
        })
        .await
        .map_err(|error| {
            CloudError::Failed(format!(
                "the metadata server did not answer {path} ({}): the agent must run in Google Cloud (Cloud Run, Compute Engine or GKE) with a service account",
                error.message
            ))
        })?;
    if response.header("metadata-flavor") != "Google" {
        return Err(CloudError::Failed(format!(
            "what answered {path} is not Google's metadata server (no Metadata-Flavor: Google), so the agent does not believe it"
        )));
    }
    if response.status != 200 {
        return Err(CloudError::Failed(format!(
            "the metadata server answered {path} with HTTP {}{}",
            response.status,
            if response.status == 404 {
                ": the agent has no service account attached"
            } else {
                ""
            }
        )));
    }
    Ok(response)
}

async fn read_metadata_text(run: &CloudCommandRun, path: &str) -> Result<String, CloudError> {
    let response = read_metadata(run, path).await?;
    Ok(if response.truncated {
        String::new()
    } else {
        response.body.trim().to_string()
    })
}

/// An access token of the agent's own service account (`GcpMetadata.token`).
pub async fn own_token(run: &CloudCommandRun) -> Result<String, CloudError> {
    let response = read_metadata(run, "instance/service-accounts/default/token").await?;
    let object = parse_json_object(&response);
    read_string(object.as_ref(), "access_token")
        .filter(|token| is_header_safe(token))
        .map(str::to_string)
        .ok_or_else(|| {
            CloudError::Failed("the metadata server answered without an access token".to_string())
        })
}

/// The project it runs in, by its id (`getProjectId`).
pub async fn project_id(run: &CloudCommandRun) -> Result<String, CloudError> {
    let id = read_metadata_text(run, "project/project-id").await?;
    if !is_project_id(&id) {
        return Err(CloudError::Failed(
            "the metadata server answered project-id with no project id".to_string(),
        ));
    }
    Ok(id)
}

/// The project it runs in, by its number (`getProjectNumber`).
pub async fn project_number(run: &CloudCommandRun) -> Result<String, CloudError> {
    let number = read_metadata_text(run, "project/numeric-project-id").await?;
    if !is_project_number(&number) {
        return Err(CloudError::Failed(
            "the metadata server answered numeric-project-id with no project number".to_string(),
        ));
    }
    Ok(number)
}

/// The region of the Cloud Run service it runs as, or `None` when it is not on Cloud Run (a VM
/// has a zone instead) or the metadata server does not say (`getRegion`).
pub async fn region(run: &CloudCommandRun) -> Option<String> {
    let value = read_metadata_text(run, "instance/region").await.ok()?;
    let region = value.rsplit('/').next().unwrap_or_default();
    is_region(region).then(|| region.to_string())
}

/// `us-central1` (`REGION_PATTERN`: `^[a-z]+-[a-z]+[0-9]{1,2}$`).
fn is_region(text: &str) -> bool {
    let Some((area, rest)) = text.split_once('-') else {
        return false;
    };
    let digits = rest.bytes().rev().take_while(u8::is_ascii_digit).count();
    let letters = &rest[..rest.len() - digits];
    !area.is_empty()
        && area.bytes().all(|byte| byte.is_ascii_lowercase())
        && (1..=2).contains(&digits)
        && !letters.is_empty()
        && letters.bytes().all(|byte| byte.is_ascii_lowercase())
}

/// Its service account (`getServiceAccountEmail`).
pub async fn service_account_email(run: &CloudCommandRun) -> Result<String, CloudError> {
    let email = read_metadata_text(run, "instance/service-accounts/default/email").await?;
    if !email.contains('@') || email.encode_utf16().count() > 256 {
        return Err(CloudError::Failed(
            "the metadata server answered with no service account".to_string(),
        ));
    }
    Ok(email)
}

/// A token of the write service account for one change, asked for with the agent's own token
/// (`generateGcpWriteToken`): never kept, lasting the 15 minutes a change needs.
pub async fn generate_gcp_write_token(
    run: &CloudCommandRun,
    own_token: &str,
    service_account: &str,
) -> Result<String, CloudError> {
    let response = run
        .send(CloudSend {
            method: CloudHttpMethod::Post,
            url: format!(
                "{IAM_CREDENTIALS_API}/projects/-/serviceAccounts/{service_account}:generateAccessToken"
            ),
            headers: vec![
                ("Authorization".to_string(), format!("Bearer {own_token}")),
                ("Accept".to_string(), "application/json".to_string()),
                ("Content-Type".to_string(), "application/json".to_string()),
                ("User-Agent".to_string(), run.runtime.user_agent.clone()),
            ],
            body: Some(format!(
                "{{\"scope\":[\"{GCP_CLOUD_PLATFORM_SCOPE}\"],\"lifetime\":\"{GCP_WRITE_TOKEN_LIFETIME_SECONDS}s\"}}"
            )),
        })
        .await
        .map_err(|error| CloudError::Failed(format!("IAM did not answer ({})", error.message)))?;
    match response.status {
        403 => Err(CloudError::Failed(format!(
            "Google Cloud refused to let the agent's own service account act as {service_account} (HTTP 403: {}): the setup command grants it Service Account Token Creator (roles/iam.serviceAccountTokenCreator) on that account alone. Run the setup command again.",
            describe_google_error(&response)
        ))),
        404 => Err(CloudError::Failed(format!(
            "the write service account {service_account} does not exist (HTTP 404). Run the setup command again, which makes it."
        ))),
        200 => {
            let object = parse_json_object(&response);
            read_string(object.as_ref(), "accessToken")
                .filter(|token| is_header_safe(token))
                .map(str::to_string)
                .ok_or_else(|| {
                    CloudError::Failed(format!(
                        "IAM answered without a token of {service_account}"
                    ))
                })
        }
        status => Err(CloudError::Failed(format!(
            "IAM answered HTTP {status}: {}",
            describe_google_error(&response)
        ))),
    }
}

/// Whether the agent's own account may ask for a token of the write account, asked of IAM
/// without asking for one (`canActAsGcpServiceAccount`; testIamPermissions needs no permission
/// of its own). Never fails: the answer says why not.
pub async fn can_act_as_service_account(
    run: &CloudCommandRun,
    own_token: &str,
    service_account: &str,
) -> (bool, String) {
    let response = run
        .send(CloudSend {
            method: CloudHttpMethod::Post,
            url: format!(
                "{IAM_API}/projects/-/serviceAccounts/{service_account}:testIamPermissions"
            ),
            headers: vec![
                ("Authorization".to_string(), format!("Bearer {own_token}")),
                ("Accept".to_string(), "application/json".to_string()),
                ("Content-Type".to_string(), "application/json".to_string()),
                ("User-Agent".to_string(), run.runtime.user_agent.clone()),
            ],
            body: Some(format!(
                "{{\"permissions\":[\"{GCP_GET_ACCESS_TOKEN_PERMISSION}\"]}}"
            )),
        })
        .await;
    let response = match response {
        Ok(response) => response,
        Err(error) => return (false, format!("IAM did not answer ({})", error.message)),
    };
    if response.status != 200 {
        return (
            false,
            format!(
                "IAM answered HTTP {}: {}",
                response.status,
                describe_google_error(&response)
            ),
        );
    }
    let may = parse_json_body(&response)
        .as_ref()
        .and_then(|json| json.get("permissions"))
        .and_then(Value::as_array)
        .is_some_and(|permissions| {
            permissions
                .iter()
                .any(|permission| permission.as_str() == Some(GCP_GET_ACCESS_TOKEN_PERMISSION))
        });
    (
        may,
        if may {
            format!("the agent's own account holds {GCP_GET_ACCESS_TOKEN_PERMISSION} on it")
        } else {
            format!(
                "the agent's own account lacks {GCP_GET_ACCESS_TOKEN_PERMISSION} on it, which Service Account Token Creator grants"
            )
        },
    )
}

/// `cloud whoami` on Google Cloud (`GcpCloud.whoami`): the project, the service account the agent
/// signs in as, where it runs, and whether it may ask for its write account's token. Sets the
/// run's write path.
pub async fn whoami(
    run: &mut CloudCommandRun,
    served_project: &str,
) -> Result<Vec<String>, CloudError> {
    let what = "for the agent's identity (the metadata server)";
    let identity = async {
        let token = own_token(run).await?;
        let email = service_account_email(run).await?;
        let number = project_number(run).await?;
        let runs_in = project_id(run).await?;
        Ok::<_, CloudError>((token, email, number, runs_in))
    }
    .await;
    let (token, email, number, runs_in) = identity.map_err(|error| run.read_failed(what, error))?;
    let mut lines = vec![
        format!(
            "Project: {served_project}{}",
            if runs_in == served_project {
                format!(" (number {number})")
            } else {
                String::new()
            }
        ),
        format!("Signed in as: the service account {email}"),
    ];
    if runs_in != served_project {
        lines.push(format!(
            "Runs in: project {runs_in} (number {number}); it changes project {served_project}, where its service account needs the roles of its changes"
        ));
    }
    lines.push(describe_write_account(run, served_project, &runs_in, &number, &token).await);
    Ok(lines)
}

/// Test connection's line about the account changes run as, and the run's write path
/// (`describeWriteAccount`).
async fn describe_write_account(
    run: &mut CloudCommandRun,
    served_project: &str,
    runs_in: &str,
    number: &str,
    own_token: &str,
) -> String {
    let settings = run.settings.clone();
    let unusable = |problem| CloudWritePath {
        state: CloudWritePathState::Unusable,
        problem: Some(problem),
    };
    if let Some(problem) = &settings.gcp_write_service_account_problem {
        run.write_path = Some(unusable(CloudWritePathProblem::UnreadableSetting));
        return format!("Write service account: {problem}");
    }
    let Some(account) = settings.gcp_write_service_account.as_deref() else {
        run.write_path = Some(CloudWritePath {
            state: CloudWritePathState::Unset,
            problem: None,
        });
        return format!(
            "Write service account: none ({RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV} is not set): changes use the agent's own service account, with whatever it allows"
        );
    };
    let write_project = get_service_account_project(account);
    if write_project != served_project && !(runs_in == write_project && number == served_project) {
        run.write_path = Some(unusable(CloudWritePathProblem::AnotherAccount));
        return format!(
            "Write service account: {account}, a service account of project {write_project}: the agent serves project {served_project}, so it changes nothing. Set {RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV} to a service account of project {served_project}"
        );
    }
    let (may, detail) = can_act_as_service_account(run, own_token, account).await;
    run.write_path = Some(if may {
        CloudWritePath {
            state: CloudWritePathState::Usable,
            problem: None,
        }
    } else {
        unusable(CloudWritePathProblem::CannotSignIn)
    });
    format!(
        "Write service account: {account}, whose token the agent asks for each change, for {} minutes ({})",
        GCP_WRITE_TOKEN_LIFETIME_SECONDS / 60,
        if may {
            format!("the agent may ask for one: {detail}")
        } else {
            format!("the agent may NOT ask for one, so every change fails: {detail}")
        }
    )
}
