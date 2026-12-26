//! What the agent sees of its cloud (`probePosture`): whether its credential gets a token and
//! where that says the services are, and the newest version that Nova speaks. A cloud whose Nova
//! is down is reachable: its investigation is the one that needs the agent most.

use super::connection::{
    resolve_openstack_read_connection, resolve_openstack_write_connection, OpenStackConnection,
    OpenStackCredential, AI_OPENSTACK_CREDENTIAL_ID_ENV,
};
use super::redact_openstack_text;
use super::session::{CloudSession, OpenStackRuntime, TimeLimit};
use super::OpenStackApiService;
use crate::posture::RawProbe;
use crate::resource_ai::ResourceAiConfig;
use ou_config::EnvSource;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::Instant;

/// How long each step of the look may take, so that it ends with a reason of its own before the
/// agent gives it up.
const LOOK_STEP_LIMIT: Duration = Duration::from_secs(5);

type Details = Vec<(&'static str, Value)>;

/// The look at the cloud these settings name.
pub(crate) async fn probe_posture(config: &ResourceAiConfig, env: &EnvSource) -> RawProbe {
    look(config, env, &OpenStackRuntime::real(config)).await
}

fn step() -> TimeLimit {
    TimeLimit::since(Instant::now(), LOOK_STEP_LIMIT)
}

fn seen(details: Details) -> RawProbe {
    RawProbe {
        details: details
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
        ..RawProbe::default()
    }
}

fn unreachable(problem: &str, details: Details) -> RawProbe {
    RawProbe {
        reach_error: Some(redact_openstack_text(problem)),
        ..seen(details)
    }
}

/// What the look says of the settings, never a secret.
fn details_of(connection: &OpenStackConnection) -> Details {
    let kind = match connection.credential {
        OpenStackCredential::ApplicationCredential { .. } => "applicationCredential",
        OpenStackCredential::Password { .. } => "password",
    };
    let source = if connection.is_agent_credential {
        AI_OPENSTACK_CREDENTIAL_ID_ENV
    } else {
        "clouds.yaml"
    };
    let is_https = connection.auth_url.starts_with("https:");
    vec![
        ("authUrl", json!(connection.auth_url)),
        ("credentialKind", json!(kind)),
        ("credentialSource", json!(source)),
        (
            "agentCredentialConfigured",
            json!(connection.is_agent_credential),
        ),
        ("endpointInterface", json!(connection.endpoint_interface)),
        ("tlsVerified", json!(is_https && connection.verify_tls)),
    ]
}

/// Whether the credential that makes changes gets a token, on an agent that may make them.
async fn write_credential_details(
    config: &ResourceAiConfig,
    env: &EnvSource,
    read: &OpenStackConnection,
    runtime: &OpenStackRuntime,
) -> Details {
    if !config.allow_writes {
        return Details::new();
    }
    let logged_in = async {
        let write = resolve_openstack_write_connection(env, read)?;
        let cloud = CloudSession::new(runtime, &write)?;
        cloud.token(step()).await.map(|_| ())
    };
    match logged_in.await {
        Ok(()) => vec![("writeCredentialWorks", json!(true))],
        Err(problem) => vec![
            ("writeCredentialWorks", json!(false)),
            (
                "writeCredentialProblem",
                json!(redact_openstack_text(&problem)),
            ),
        ],
    }
}

pub(super) async fn look(
    config: &ResourceAiConfig,
    env: &EnvSource,
    runtime: &OpenStackRuntime,
) -> RawProbe {
    let connection = match resolve_openstack_read_connection(env) {
        Ok(connection) => connection,
        Err(problem) => return unreachable(&problem, Details::new()),
    };
    let mut details = details_of(&connection);
    let cloud = match CloudSession::new(runtime, &connection) {
        Ok(cloud) => cloud,
        Err(problem) => return unreachable(&problem, details),
    };
    let token = match cloud.token(step()).await {
        Ok(token) => token,
        Err(problem) => return unreachable(&problem, details),
    };
    let regions: Vec<&str> = token.regions().into_iter().collect();
    details.extend([
        ("region", json!(cloud.region_of(&token))),
        ("regions", json!(regions.join(","))),
        ("projectName", json!(token.project_name)),
        ("hasAccessRules", json!(token.has_access_rules)),
    ]);
    details.extend(write_credential_details(config, env, &connection, runtime).await);
    let tool_version = match cloud.locate(&token, OpenStackApiService::Compute) {
        Ok(base) => cloud.compute_version(&base, step()).await.newest,
        Err(_) => {
            details.push(("computeEndpoint", json!("not in the catalog")));
            None
        }
    };
    RawProbe {
        tool_version,
        reachable: true,
        ..seen(details)
    }
}

#[cfg(test)]
mod tests;
