//! A cloud of a test's own, in the place of the network: it answers as a healthy one does, or
//! what the test says (Node's `FakeOpenStack.ts`).

use super::connection::OpenStackConnection;
use super::executor::execute_with;
use super::session::OpenStackRuntime;
use crate::direct_http::{
    DirectError, DirectFuture, DirectRequest, DirectResponse, DirectTransport, FailureKind,
};
use crate::resource_ai::{
    evaluate_resource_argv, tokenize_resource_command, GuardedCommand, ResourceAiConfig,
    ResourceCommandExecutionResult,
};
use http::header::HeaderMap;
use http::Method;
use ou_config::EnvSource;
use ou_resource_policy::AiResourceType;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub(super) const AUTH_URL: &str = "https://cloud.example/identity/v3";
pub(super) const CREDENTIAL_ID: &str = "5e5ac0c2a1b04b4f9e4fd0c7a9d1e2f3";
pub(super) const CREDENTIAL_SECRET: &str = "monitoring-secret-of-the-test";
/// What Nova answers at its root.
pub(super) const NOVA_ROOT: &str = "/compute/";

/// What the cloud does with a request: how long it takes, and what comes back.
pub(super) type Reply = (Duration, Result<DirectResponse, DirectError>);

/// An answer with this status and body.
pub(super) fn answer(status: u16, body: &str) -> Reply {
    let response = DirectResponse {
        status,
        body: body.to_string(),
        ..DirectResponse::default()
    };
    (Duration::ZERO, Ok(response))
}

/// No answer.
pub(super) fn silence(kind: FailureKind, code: Option<&'static str>, message: &str) -> Reply {
    (Duration::ZERO, Err(DirectError::new(kind, message, code)))
}

/// Keystone's answer to a login: `token` with its id.
pub(super) fn logged_in(id: &str, token: &Value) -> Result<Reply, Box<dyn std::error::Error>> {
    let response = DirectResponse {
        status: 201,
        headers: HeaderMap::from_iter([(
            http::HeaderName::from_static("x-subject-token"),
            id.parse()?,
        )]),
        body: json!({ "token": token }).to_string(),
        ..DirectResponse::default()
    };
    Ok((Duration::ZERO, Ok(response)))
}

/// Nova's list of the versions it speaks.
pub(super) fn nova_versions(newest: &str, oldest: &str) -> Value {
    json!({ "versions": [
        { "id": "v2.0", "version": "", "min_version": "" },
        { "id": "v2.1", "version": newest, "min_version": oldest },
    ] })
}

/// One service of a catalog, with these regions, interfaces and addresses.
pub(super) fn service(service_type: &str, endpoints: &[(&str, &str, &str)]) -> Value {
    let endpoints: Vec<Value> = endpoints
        .iter()
        .map(|(region, interface, url)| {
            json!({ "region_id": region, "interface": interface, "url": url })
        })
        .collect();
    json!({ "type": service_type, "endpoints": endpoints })
}

/// The catalog of a cloud with one region and public addresses alone.
fn catalog() -> Value {
    let paths = [
        ("compute", "compute/v2.1"),
        ("placement", "placement"),
        ("network", "networking"),
        ("block-storage", "volume/v3"),
        ("image", "image"),
        ("identity", "identity"),
        ("sharev2", "share/v2"),
        ("dns", "dns"),
        ("object-store", "swift/v1/AUTH_abc"),
        ("database", "database/v1.0/abc"),
    ];
    let services: Vec<Value> = paths
        .iter()
        .map(|(service_type, path)| {
            let url = format!("https://cloud.example/{path}");
            service(service_type, &[("RegionOne", "public", &url)])
        })
        .collect();
    json!(services)
}

/// A token that lasts, for the whole cloud.
pub(super) fn token() -> Value {
    json!({
        "expires_at": "2099-01-01T00:00:00.000000Z",
        "project": { "name": "monitoring" },
        "catalog": catalog(),
    })
}

/// What a healthy cloud answers. Its lists are empty.
fn healthy(request: &DirectRequest, logins: usize) -> Reply {
    let lists = [
        "agents",
        "hypervisors",
        "regions",
        "resource_providers",
        "servers",
        "services",
        "shares",
        "zones",
    ];
    if request.method == Method::POST && request.path == "/identity/v3/auth/tokens" {
        let id = format!("token-{logins}");
        return logged_in(&id, &token()).unwrap_or_else(|_| answer(500, "no token"));
    }
    if request.path == NOVA_ROOT {
        return answer(200, &nova_versions("2.104", "2.1").to_string());
    }
    let lists: serde_json::Map<String, Value> = lists
        .iter()
        .map(|name| ((*name).to_string(), json!([])))
        .collect();
    answer(200, &Value::Object(lists).to_string())
}

/// The agent's settings, with a credential of its own, and `more`.
pub(super) fn settings(more: &[(&str, &str)]) -> EnvSource {
    let own = [
        ("OS_CLIENT_CONFIG_FILE", "/nonexistent/clouds.yaml"),
        ("OPENSTACK_AUTH_URL", AUTH_URL),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID",
            CREDENTIAL_ID,
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET",
            CREDENTIAL_SECRET,
        ),
    ];
    EnvSource::from_pairs(own.iter().chain(more).copied())
}

/// `command` as the guard hands it to the executor.
pub(super) fn guarded(command: &str, timeout_in_ms: u64) -> Result<GuardedCommand, String> {
    let argv = tokenize_resource_command(command)?;
    let policy = evaluate_resource_argv(AiResourceType::OpenStackCloud, &argv);
    Ok(GuardedCommand {
        resource_type: AiResourceType::OpenStackCloud,
        program: policy.program.clone(),
        args: policy.args.clone(),
        argv,
        tier: policy.tier,
        display_command: policy.display_command.clone(),
        policy,
        timeout_in_ms,
    })
}

/// A header of a request.
pub(super) fn header<'r>(request: &'r DirectRequest, name: &str) -> Option<&'r str> {
    let found = request.headers.iter().find(|(header, _)| header == name);
    found.map(|(_, value)| value.as_str())
}

pub(super) struct FakeCloud {
    pub(super) runtime: OpenStackRuntime,
    seen: Arc<Mutex<Vec<DirectRequest>>>,
}

impl FakeCloud {
    /// A healthy cloud, but for what `instead` answers.
    pub(super) fn new(
        instead: impl Fn(&DirectRequest) -> Option<Reply> + Send + Sync + 'static,
    ) -> Self {
        let seen: Arc<Mutex<Vec<DirectRequest>>> = Arc::default();
        let log = Arc::clone(&seen);
        let transport: DirectTransport = Arc::new(move |request: DirectRequest| -> DirectFuture {
            let logins = {
                let mut seen = log.lock();
                seen.push(request.clone());
                seen.iter().filter(|sent| is_login(sent)).count()
            };
            let reply = instead(&request).unwrap_or_else(|| healthy(&request, logins));
            Box::pin(async move {
                let (takes, answer) = reply;
                // As the real transport: no longer than the request has.
                if takes >= request.timeout {
                    tokio::time::sleep(request.timeout).await;
                    return Err(DirectError::new(FailureKind::Timeout, "no answer", None));
                }
                tokio::time::sleep(takes).await;
                answer
            })
        });
        let runtime = OpenStackRuntime {
            transport,
            user_agent: "oneuptime-resource-ai-agent/test".to_string(),
            kept: Arc::default(),
        };
        Self { runtime, seen }
    }

    pub(super) async fn run(
        &self,
        env: &EnvSource,
        command: &str,
    ) -> Result<ResourceCommandExecutionResult, String> {
        self.run_within(env, command, 30_000).await
    }

    pub(super) async fn run_within(
        &self,
        env: &EnvSource,
        command: &str,
        timeout_in_ms: u64,
    ) -> Result<ResourceCommandExecutionResult, String> {
        let config = ResourceAiConfig::from_env(env, Some(AiResourceType::OpenStackCloud));
        let guarded = guarded(command, timeout_in_ms)?;
        Ok(execute_with(&config, env, &guarded, &self.runtime).await)
    }

    pub(super) fn requests(&self) -> Vec<DirectRequest> {
        self.seen.lock().clone()
    }

    pub(super) fn logins(&self) -> Vec<DirectRequest> {
        let mut sent = self.requests();
        sent.retain(is_login);
        sent
    }

    /// What it was asked beside the logins and Nova's versions.
    pub(super) fn calls(&self) -> Vec<DirectRequest> {
        let mut sent = self.requests();
        sent.retain(|request| !is_login(request) && request.path != NOVA_ROOT);
        sent
    }
}

fn is_login(request: &DirectRequest) -> bool {
    request.path.ends_with("/auth/tokens")
}

/// None of the test's secrets is in what the agent says.
pub(super) fn assert_no_secret(said: &impl std::fmt::Debug) {
    let said = format!("{said:?}");
    assert!(!said.contains(CREDENTIAL_SECRET), "{said}");
    assert!(!said.contains("token-1"), "{said}");
}

/// The connection of these settings.
pub(super) fn connection(more: &[(&str, &str)]) -> Result<OpenStackConnection, String> {
    super::connection::resolve_openstack_read_connection(&settings(more))
}
