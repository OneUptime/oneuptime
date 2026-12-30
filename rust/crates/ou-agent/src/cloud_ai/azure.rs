//! The Azure Cloud AI agent's side of Azure (Node's `Executors/Cloud/AzureIdentity.ts` and the
//! ARM client and whoami of `AzureOperations.ts`): tokens for Azure Resource Manager from the
//! managed identities of where it runs, and the calls made with them.
//!
//! - Container Apps (and App Service): `IDENTITY_ENDPOINT` with the secret `IDENTITY_HEADER`
//!   (sent as `X-IDENTITY-HEADER`), api-version 2019-08-01;
//! - anywhere else in Azure (a VM, a scale set): the Instance Metadata Service,
//!   `http://169.254.169.254/metadata/identity/oauth2/token`, api-version 2018-02-01, with
//!   `Metadata: true`.
//!
//! The agent's own identity reads (`AZURE_CLIENT_ID` picks a user-assigned one). The write
//! identity (`ONEUPTIME_AI_AZURE_WRITE_IDENTITY`) - what a change runs as - is asked for by its
//! resource ID, once for each change, and never kept. Neither endpoint is ever reached through a
//! proxy.

use super::http::{
    is_header_safe, is_platform_host, parse_json_object, read_array, read_object, read_string,
    shorten_cloud_text, CloudHttpMethod, CloudTransportError,
};
use super::run::{show_cloud_id, CloudApiError, CloudCommandRun, CloudError, CloudSend};
use super::settings::{
    describe_azure_write_identity_elsewhere, AzureWriteIdentity,
    RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV, RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV,
};
use base64::Engine as _;
use ou_config::EnvSource;
use ou_resource_policy::cloud_catalog::{
    CloudWritePath, CloudWritePathProblem, CloudWritePathState,
};
use serde_json::{Map, Value};

pub const IDENTITY_ENDPOINT_ENV: &str = "IDENTITY_ENDPOINT";
pub const IDENTITY_HEADER_ENV: &str = "IDENTITY_HEADER";
pub const AZURE_CLIENT_ID_ENV: &str = "AZURE_CLIENT_ID";
pub const AZURE_IDENTITY_API_VERSION: &str = "2019-08-01";
pub const AZURE_IMDS_API_VERSION: &str = "2018-02-01";
pub const AZURE_IMDS_TOKEN_URL: &str = "http://169.254.169.254/metadata/identity/oauth2/token";
pub const ARM_TOKEN_RESOURCE: &str = "https://management.azure.com/";
pub const ARM_ENDPOINT: &str = "https://management.azure.com";
pub const ARM_HOST: &str = "management.azure.com";
pub const SUBSCRIPTIONS_API_VERSION: &str = "2022-12-01";

/// How the identity endpoint is told which user-assigned identity, by its resource ID.
pub const IDENTITY_ENDPOINT_RESOURCE_ID_PARAMETER: &str = "mi_res_id";

/// How the Instance Metadata Service is told which user-assigned identity, by its resource ID.
pub const IMDS_RESOURCE_ID_PARAMETER: &str = "msi_res_id";

fn read_trimmed(env: &EnvSource, name: &str) -> String {
    env.get(name)
        .map(|value| value.trim().to_string())
        .unwrap_or_default()
}

fn is_guid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(group, length)| {
                group.len() == length && group.chars().all(|c| c.is_ascii_hexdigit())
            })
}

/// The object id a token names - its `oid` claim - lowercased: what the Activity Log names as the
/// caller of every change made with it. Read, never verified (`readAzureTokenObjectId`).
pub fn read_azure_token_object_id(token: Option<&str>) -> Option<String> {
    let payload = token?
        .split('.')
        .nth(1)
        .filter(|payload| !payload.is_empty())?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    let oid = claims.get("oid")?.as_str()?;
    is_guid(oid).then(|| oid.to_lowercase())
}

/// Which managed identity a token is asked for.
#[derive(Debug, Clone, Copy)]
enum AzureIdentityChoice<'a> {
    Own { client_id: &'a str },
    Write { identity: &'a AzureWriteIdentity },
}

/// A managed identity's token (`AzureManagedIdentityToken`).
#[derive(Clone, PartialEq, Eq)]
pub struct AzureManagedIdentityToken {
    pub token: String,
    /// The identity's object id (its `oid` claim).
    pub principal_id: Option<String>,
}

impl std::fmt::Debug for AzureManagedIdentityToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AzureManagedIdentityToken")
            .field("principal_id", &self.principal_id)
            .finish_non_exhaustive()
    }
}

fn with_query(url: &mut url::Url, pairs: &[(&str, &str)]) {
    // `searchParams.set`: one value per name, replacing any already there.
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(name, _)| !pairs.iter().any(|(set, _)| set == name))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    let mut query = url.query_pairs_mut();
    query.clear();
    for (name, value) in &kept {
        query.append_pair(name, value);
    }
    for (name, value) in pairs {
        query.append_pair(name, value);
    }
}

/// One token of one managed identity, from the identity endpoint of where the agent runs (or
/// IMDS) (`requestManagedIdentityToken`). The message of a failure says what to check.
async fn request_managed_identity_token(
    run: &CloudCommandRun,
    env: &EnvSource,
    choice: AzureIdentityChoice<'_>,
) -> Result<AzureManagedIdentityToken, CloudError> {
    let client_id = match choice {
        AzureIdentityChoice::Own { client_id } => client_id,
        AzureIdentityChoice::Write { .. } => "",
    };
    if !client_id.is_empty() && !is_guid(client_id) {
        return Err(CloudError::Failed(format!(
            "{AZURE_CLIENT_ID_ENV}=\"{}\" is not a client id (a GUID).",
            ou_resource_policy::core::utf16_prefix(client_id, 64)
        )));
    }
    let endpoint = read_trimmed(env, IDENTITY_ENDPOINT_ENV);
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    let (url, headers, source) = if !endpoint.is_empty() {
        let header = read_trimmed(env, IDENTITY_HEADER_ENV);
        let mut url = url::Url::parse(&endpoint)
            .map_err(|_| CloudError::Failed(format!("{IDENTITY_ENDPOINT_ENV} is not a URL.")))?;
        let allowed = url.scheme() == "https"
            || (url.scheme() == "http" && url.host_str().is_some_and(is_platform_host));
        if !url.username().is_empty() || url.password().is_some() || !allowed {
            return Err(CloudError::Failed(format!(
                "{IDENTITY_ENDPOINT_ENV} must be the platform's identity endpoint (http:// on a loopback address, or https://)."
            )));
        }
        if header.is_empty() || !is_header_safe(&header) {
            return Err(CloudError::Failed(format!(
                "{IDENTITY_ENDPOINT_ENV} is set but {IDENTITY_HEADER_ENV} is not: the managed identity endpoint needs both (the platform sets them)."
            )));
        }
        pairs.push(("api-version", AZURE_IDENTITY_API_VERSION));
        pairs.push(("resource", ARM_TOKEN_RESOURCE));
        if !client_id.is_empty() {
            pairs.push(("client_id", client_id));
        }
        if let AzureIdentityChoice::Write { identity } = choice {
            pairs.push((
                IDENTITY_ENDPOINT_RESOURCE_ID_PARAMETER,
                &identity.resource_id,
            ));
        }
        with_query(&mut url, &pairs);
        (
            url.to_string(),
            vec![
                ("X-IDENTITY-HEADER".to_string(), header),
                ("Accept".to_string(), "application/json".to_string()),
            ],
            "the managed identity endpoint",
        )
    } else {
        let mut url = url::Url::parse(AZURE_IMDS_TOKEN_URL)
            .map_err(|error| CloudError::Failed(error.to_string()))?;
        pairs.push(("api-version", AZURE_IMDS_API_VERSION));
        pairs.push(("resource", ARM_TOKEN_RESOURCE));
        if !client_id.is_empty() {
            pairs.push(("client_id", client_id));
        }
        if let AzureIdentityChoice::Write { identity } = choice {
            pairs.push((IMDS_RESOURCE_ID_PARAMETER, &identity.resource_id));
        }
        with_query(&mut url, &pairs);
        (
            url.to_string(),
            vec![
                ("Metadata".to_string(), "true".to_string()),
                ("Accept".to_string(), "application/json".to_string()),
            ],
            "the Azure Instance Metadata Service",
        )
    };
    let uses_endpoint = !endpoint.is_empty();
    let response = run
        .send(CloudSend {
            method: CloudHttpMethod::Get,
            url,
            headers,
            body: None,
        })
        .await
        .map_err(|error| {
            CloudError::Failed(if uses_endpoint {
                format!("{source} did not answer: {}.", error.message)
            } else {
                format!(
                    "{source} did not answer ({}): the agent must run in Azure with a managed identity (a Container App sets {IDENTITY_ENDPOINT_ENV} and {IDENTITY_HEADER_ENV}).",
                    error.message
                )
            })
        })?;
    let object = parse_json_object(&response);
    let token = read_string(object.as_ref(), "access_token").filter(|token| is_header_safe(token));
    match token {
        Some(token) if response.status == 200 => Ok(AzureManagedIdentityToken {
            token: token.to_string(),
            principal_id: read_azure_token_object_id(Some(token)),
        }),
        _ => {
            let reason = read_string(object.as_ref(), "error_description")
                .filter(|text| !text.is_empty())
                .or_else(|| read_string(object.as_ref(), "message").filter(|text| !text.is_empty()))
                .or_else(|| read_string(object.as_ref(), "error"))
                .unwrap_or_default();
            let said = if reason.is_empty() {
                String::new()
            } else {
                format!(" ({})", shorten_cloud_text(reason))
            };
            Err(CloudError::Failed(match choice {
                AzureIdentityChoice::Write { identity } => format!(
                    "{source} answered HTTP {} and no token of the write identity {}{said}. Attach that identity where the agent runs - the setup command attaches it to the agent's Container App - or run the setup command again, which makes it.",
                    response.status, identity.name
                ),
                AzureIdentityChoice::Own { .. } => format!(
                    "{source} answered HTTP {} and no token{said}. Check that the agent has a managed identity{}.",
                    response.status,
                    if client_id.is_empty() {
                        String::new()
                    } else {
                        format!(" and that {AZURE_CLIENT_ID_ENV} is its client id")
                    }
                ),
            }))
        }
    }
}

/// The identity the agent signs in as, in words (`AzureTokenProvider.describeIdentity`).
pub fn describe_identity(env: &EnvSource) -> String {
    let place = if read_trimmed(env, IDENTITY_ENDPOINT_ENV).is_empty() {
        "the managed identity of the machine it runs on (IMDS)"
    } else {
        "the Container App's managed identity"
    };
    let client_id = read_trimmed(env, AZURE_CLIENT_ID_ENV);
    if client_id.is_empty() {
        format!("{place}, system-assigned")
    } else {
        format!("{place}, user-assigned (client id {client_id}, {AZURE_CLIENT_ID_ENV})")
    }
}

/// An ARM answer (`ArmAnswer`).
#[derive(Debug, Clone)]
pub struct ArmAnswer {
    pub status: u16,
    /// Header names lowercased.
    pub headers: std::collections::BTreeMap<String, String>,
    pub json: Option<Map<String, Value>>,
}

/// Azure Resource Manager, called with one identity's token (`ArmClient`).
pub struct ArmClient<'a> {
    pub token: &'a str,
    /// How the identity is named when Azure does not accept its token.
    pub identity_name: &'a str,
    /// What to add when Azure refuses the identity a permission: who needs it and how.
    pub describe_missing_permission: &'a (dyn Fn(&str) -> String + Sync),
}

impl std::fmt::Debug for ArmClient<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ArmClient")
            .field("identity_name", &self.identity_name)
            .finish_non_exhaustive()
    }
}

/// One ARM request (`ArmClient.request`'s data).
#[derive(Debug, Clone, Copy)]
pub struct ArmRequest<'a> {
    pub method: CloudHttpMethod,
    /// A resource id (and suffix), or a full `https://management.azure.com` URL (polling).
    pub path: &'a str,
    pub api_version: Option<&'a str>,
    pub query: &'a [(&'a str, &'a str)],
    pub body: Option<&'a Value>,
    pub permission: &'a str,
}

/// One Azure Resource Manager call (`ArmClient.request`). A URL Azure points the agent at that is
/// not Azure Resource Manager is never followed.
pub async fn arm_request(
    run: &CloudCommandRun,
    client: &ArmClient<'_>,
    request: ArmRequest<'_>,
) -> Result<ArmAnswer, CloudError> {
    let permission = request.permission;
    let mut url = if request.path.starts_with("https://") {
        let url =
            url::Url::parse(request.path).map_err(|error| CloudError::Failed(error.to_string()))?;
        let host = url.host_str().unwrap_or_default();
        let with_port = match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        };
        if with_port != ARM_HOST || !url.username().is_empty() || url.password().is_some() {
            return Err(CloudError::Api(CloudApiError {
                status: 0,
                code: None,
                description: format!(
                    "Azure pointed the agent at {}, which is not Azure Resource Manager, so the agent did not follow it.",
                    shorten_cloud_text(&url.origin().ascii_serialization())
                ),
                is_access_denied: false,
            }));
        }
        url
    } else {
        url::Url::parse(&format!("{ARM_ENDPOINT}{}", request.path))
            .map_err(|error| CloudError::Failed(error.to_string()))?
    };
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    if let Some(version) = request.api_version {
        pairs.push(("api-version", version));
    }
    pairs.extend(request.query.iter().copied());
    if !pairs.is_empty() {
        with_query(&mut url, &pairs);
    }
    let mut headers = vec![
        (
            "Authorization".to_string(),
            format!("Bearer {}", client.token),
        ),
        ("Accept".to_string(), "application/json".to_string()),
        ("User-Agent".to_string(), run.runtime.user_agent.clone()),
    ];
    let body = match request.body {
        Some(body) => {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
            Some(body.to_string())
        }
        None => (request.method == CloudHttpMethod::Post).then(String::new),
    };
    let response = run
        .send(CloudSend {
            method: request.method,
            url: url.to_string(),
            headers,
            body,
        })
        .await
        .map_err(|error| {
            CloudError::Transport(CloudTransportError::new(
                error.kind,
                format!("{permission} at {ARM_ENDPOINT}: {}", error.message),
            ))
        })?;
    let object = parse_json_object(&response);
    if (200..300).contains(&response.status) {
        return Ok(ArmAnswer {
            status: response.status,
            headers: response.headers.clone(),
            json: object,
        });
    }
    let error = read_object(object.as_ref(), "error");
    let code = read_string(error, "code").map(str::to_string);
    let message = shorten_cloud_text(read_string(error, "message").unwrap_or_default());
    let head = format!(
        "Azure refused {permission} (HTTP {}{}){}",
        response.status,
        code.as_deref()
            .map_or_else(String::new, |code| format!(" {code}")),
        if message.is_empty() {
            String::new()
        } else {
            format!(": {message}")
        }
    );
    if (300..400).contains(&response.status) {
        return Err(CloudError::Api(CloudApiError {
            status: response.status,
            code,
            description: format!(
                "Azure answered {permission} with a redirect (HTTP {}), which the agent never follows.",
                response.status
            ),
            is_access_denied: false,
        }));
    }
    if response.status == 401 {
        return Err(CloudError::Api(CloudApiError {
            status: response.status,
            code,
            description: format!(
                "{head}. Azure did not accept the token of {}.",
                client.identity_name
            ),
            is_access_denied: false,
        }));
    }
    let is_access_denied = response.status == 403
        || matches!(
            code.as_deref(),
            Some("AuthorizationFailed" | "LinkedAuthorizationFailed")
        );
    Err(CloudError::Api(CloudApiError {
        status: response.status,
        code,
        description: if is_access_denied {
            format!(
                "{head}. {}",
                (client.describe_missing_permission)(permission)
            )
        } else {
            format!("{head}.")
        },
        is_access_denied,
    }))
}

/// A token of the agent's own identity (`AzureTokenProvider.get`).
pub async fn own_token(
    run: &CloudCommandRun,
    env: &EnvSource,
) -> Result<AzureManagedIdentityToken, CloudError> {
    request_managed_identity_token(
        run,
        env,
        AzureIdentityChoice::Own {
            client_id: &read_trimmed(env, AZURE_CLIENT_ID_ENV),
        },
    )
    .await
}

/// The object id of each write identity, as Azure's last token of it said (`writePrincipal`): the
/// token is never kept, the id is, for the agent's life.
static WRITE_PRINCIPALS: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<String, String>>,
> = std::sync::LazyLock::new(Default::default);

/// The write identity's object id from the last token of it the agent was given, if any.
pub fn write_principal_seen(identity: &AzureWriteIdentity) -> Option<String> {
    WRITE_PRINCIPALS
        .lock()
        .get(&identity.resource_id.to_lowercase())
        .cloned()
}

/// A token of the write identity for one change, asked for by its resource ID and never kept
/// (`requestAzureWriteToken`). Azure's token names the identity it was made for: a setting that
/// says another object id is warned of, and Azure's word wins.
pub async fn write_token(
    run: &CloudCommandRun,
    env: &EnvSource,
    identity: &AzureWriteIdentity,
) -> Result<AzureManagedIdentityToken, CloudError> {
    let answer =
        request_managed_identity_token(run, env, AzureIdentityChoice::Write { identity }).await?;
    if let Some(principal) = &answer.principal_id {
        WRITE_PRINCIPALS
            .lock()
            .insert(identity.resource_id.to_lowercase(), principal.clone());
    }
    if let (Some(principal), Some(configured)) = (
        answer.principal_id.as_deref(),
        run.settings.azure_write_principal_id.as_deref(),
    ) {
        if principal != configured {
            tracing::warn!(
                "Azure's token of the write identity names object id {principal}, but {RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV} says {configured}: the agent goes by what Azure says. Run the setup command again to set it right."
            );
        }
    }
    Ok(answer)
}

/// What the subscription is called and its state, read with the agent's own identity
/// (`readSubscription`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Subscription {
    pub(crate) name: Option<String>,
    pub(crate) state: Option<String>,
    /// The object id of the agent's own identity, from the token it read with
    /// (`AzureTokenProvider.principalId`).
    pub(crate) own_principal_id: Option<String>,
}

pub(crate) async fn read_subscription(
    run: &CloudCommandRun,
    env: &EnvSource,
    subscription_id: &str,
) -> Result<Subscription, CloudError> {
    let path = format!("/subscriptions/{subscription_id}");
    let (own_principal_id, answer) = read_as_itself(run, env, &path).await?;
    Ok(Subscription {
        name: read_string(answer.json.as_ref(), "displayName").map(str::to_string),
        state: read_string(answer.json.as_ref(), "state").map(str::to_string),
        own_principal_id,
    })
}

/// The one subscription the agent's own identity can read (`resolveSubscription`).
pub(super) async fn only_subscription(
    run: &CloudCommandRun,
    env: &EnvSource,
) -> Result<String, CloudError> {
    let (_, answer) = read_as_itself(run, env, "/subscriptions").await?;
    let subscriptions = read_array(answer.json.as_ref(), "value").iter();
    let ids: Vec<&str> = subscriptions
        .filter_map(|one| read_string(one.as_object(), "subscriptionId"))
        .filter(|id| !id.is_empty())
        .collect();
    match ids.as_slice() {
        [id] => Ok(id.to_lowercase()),
        ids => Err(CloudError::Failed(format!(
            "the agent's managed identity can read {} subscriptions, so it cannot tell which one it serves. Set AZURE_SUBSCRIPTION_ID.",
            ids.len()
        ))),
    }
}

/// What Azure Resource Manager says at `path`, a subscription or all of them, read with the
/// agent's own identity, whose object id comes first.
async fn read_as_itself(
    run: &CloudCommandRun,
    env: &EnvSource,
    path: &str,
) -> Result<(Option<String>, ArmAnswer), CloudError> {
    let token = own_token(run, env).await?;
    let identity = describe_identity(env);
    let missing = |permission: &str| {
        format!("The agent's identity ({identity}) lacks {permission} on the subscription.")
    };
    let answer = arm_request(
        run,
        &ArmClient {
            token: &token.token,
            identity_name: &identity,
            describe_missing_permission: &missing,
        },
        ArmRequest {
            method: CloudHttpMethod::Get,
            path,
            api_version: Some(SUBSCRIPTIONS_API_VERSION),
            query: &[],
            body: None,
            permission: "Microsoft.Resources/subscriptions/read",
        },
    )
    .await?;
    Ok((token.principal_id, answer))
}

/// `cloud whoami` on Azure (`AzureCloud.whoami`): the subscription, who the agent signs in as,
/// and whether it can sign in as its write identity. Sets the run's write path.
pub async fn whoami(
    run: &mut CloudCommandRun,
    env: &EnvSource,
    subscription_id: &str,
) -> Result<Vec<String>, CloudError> {
    let subscription = read_subscription(run, env, subscription_id)
        .await
        .map_err(|error| {
            run.read_failed(&format!("about the subscription {subscription_id}"), error)
        })?;
    let mut lines = vec![
        format!(
            "Subscription: {subscription_id}{}{}",
            subscription
                .name
                .map_or_else(String::new, |name| format!(" ({name})")),
            subscription
                .state
                .map_or_else(String::new, |state| format!(", {state}"))
        ),
        format!("Signed in as: {}", describe_identity(env)),
    ];
    lines.push(
        describe_write_identity(
            run,
            env,
            subscription_id,
            subscription.own_principal_id.as_deref(),
        )
        .await,
    );
    Ok(lines)
}

/// Test connection's line about the identity changes run as (`describeWriteIdentity`): none, one
/// the agent will not use, or one it may - which only asking Azure for its token can tell. The
/// token is used for nothing.
async fn describe_write_identity(
    run: &mut CloudCommandRun,
    env: &EnvSource,
    subscription_id: &str,
    own: Option<&str>,
) -> String {
    let settings = run.settings.clone();
    let unusable = |problem| CloudWritePath {
        state: CloudWritePathState::Unusable,
        problem: Some(problem),
    };
    if let Some(problem) = &settings.azure_write_identity_problem {
        run.write_path = Some(unusable(CloudWritePathProblem::UnreadableSetting));
        return format!("Write identity: {problem}");
    }
    let Some(identity) = &settings.azure_write_identity else {
        run.write_path = Some(CloudWritePath {
            state: CloudWritePathState::Unset,
            problem: None,
        });
        return format!(
            "Write identity: none ({RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV} is not set): changes use the agent's own identity, with whatever it allows"
        );
    };
    if let Some(elsewhere) = describe_azure_write_identity_elsewhere(identity, subscription_id) {
        run.write_path = Some(unusable(CloudWritePathProblem::AnotherAccount));
        return format!("Write identity: {elsewhere}");
    }
    // By its name and resource group, lowercased as Azure reads it.
    let shown = format!(
        "{} (resource group {})",
        identity.name,
        show_cloud_id(
            ou_resource_policy::cloud_catalog::CloudProvider::Azure,
            &identity.resource_group
        )
    );
    let check = match write_token(run, env, identity).await {
        Ok(answer) => {
            let mut check = format!(
                "the agent can sign in as it{}",
                answer
                    .principal_id
                    .as_deref()
                    .map_or_else(String::new, |id| format!(", as object id {id}"))
            );
            if let (Some(principal), Some(configured)) = (
                answer.principal_id.as_deref(),
                settings.azure_write_principal_id.as_deref(),
            ) {
                if configured != principal {
                    check = format!(
                        "{check}; {RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV} says {configured}, which is not its object id, so the agent goes by what Azure says"
                    );
                }
            }
            if answer.principal_id.is_some() && answer.principal_id.as_deref() == own {
                check = format!(
                    "{check}, which is the agent's own identity as well: give the agent an identity of its own that only reads"
                );
            }
            run.write_path = Some(CloudWritePath {
                state: CloudWritePathState::Usable,
                problem: None,
            });
            check
        }
        Err(error) => {
            run.write_path = Some(unusable(CloudWritePathProblem::CannotSignIn));
            format!("the agent can NOT sign in as it, so every change fails: {error}")
        }
    };
    format!("Write identity: {shown}, which the agent signs in as for each change ({check})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tokens_object_id_is_read_from_its_payload() {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode("{\"oid\":\"AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE\"}");
        assert_eq!(
            read_azure_token_object_id(Some(&format!("h.{payload}.s"))).as_deref(),
            Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
        );
        assert_eq!(read_azure_token_object_id(Some("not-a-token")), None);
        assert_eq!(read_azure_token_object_id(None), None);
        let env =
            EnvSource::from_pairs([("IDENTITY_ENDPOINT", "http://localhost:42356/msi/token")]);
        assert_eq!(
            describe_identity(&env),
            "the Container App's managed identity, system-assigned"
        );
    }
}
