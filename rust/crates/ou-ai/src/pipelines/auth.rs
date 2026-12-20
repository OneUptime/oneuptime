//! Authentication, tenant isolation, RBAC, AI agent auth, and SSRF guards.

use super::*;
use crate::api::{
    AI_RECHARGE_PERMISSIONS, AUTHENTICATION_REQUIRED_MESSAGE, NOT_AUTHORIZED_FOR_PROJECT_MESSAGE,
};
use crate::llm::{build_llm_ssrf_policy, scrub_internal_addresses, DnsLookup};
use crate::store::{AiAgentRecord, AiRunRecord};
use crate::AiError;
use axum::extract::FromRequestParts;
use axum::http::{HeaderMap, HeaderName};
use ou_base_api::{resolve_caller, AuthRequestInput};
use ou_db_pg::{InteractionProps, UserType};
use ou_http_kit::PinnedDnsResolver;
use ou_security::{ComponentKeyKind, WrongKeyRefusal};
use ou_telemetry::exception::sha256_hex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use url::Url;

// ============================================================================
// 2b. Authentication, Tenant Isolation, RBAC, AI Agent Auth & SSRF Guards
// ============================================================================

/// Spoofable internal identity/permission headers stripped before invoking `AuthResolver`.
pub(crate) const SPOOFABLE_HEADERS: &[&str] = &[
    "x-user-id",
    "x-permissions",
    "x-ou-user-id",
    "x-ou-permissions",
    "x-ou-is-master-admin",
    "x-ou-is-root",
    "x-is-master-admin",
    "x-is-root",
];

/// Permissions permitting read access to project AI pipeline resources.
pub(super) const AI_PIPELINE_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "ReadProject",
    "ReadIncident",
    "ReadAlert",
    "ReadLlmLog",
    "ReadProjectLlm",
    "ReadTelemetryException",
    "ReadSecurityCase",
    "ReadRunbook",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
];

/// Permissions permitting mutating/executing AI pipeline operations in a project.
pub(super) const AI_PIPELINE_WRITE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "EditProject",
    "CreateIncident",
    "EditIncident",
    "CreateAlert",
    "EditAlert",
    "RunbookAdmin",
    "EditRunbook",
    "EditTelemetryException",
    "EditSecurityCase",
    "SettingsAdmin",
    "SettingsMember",
    "CreateProjectLlm",
    "EditProjectLlm",
    "CreateAiConversation",
    "EditAiConversation",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PipelineAccess {
    Read,
    Write,
    Billing,
    MasterAdmin,
    /// A member of the project, to read: the route reads its record with the person's own
    /// permissions ([`crate::viewer::Viewer`]), as Node's route does, so no list is asked here.
    MemberRead,
    /// A member of the project, to change something: as [`Self::MemberRead`], and a read-only
    /// credential is refused.
    MemberWrite,
}

impl PipelineAccess {
    /// Whether the route changes something, so a read-only credential is refused.
    pub(super) fn is_write(self) -> bool {
        !matches!(self, Self::Read | Self::MemberRead)
    }
}

pub(crate) fn holds_any_permission(
    props: &InteractionProps,
    project_id: &str,
    permissions: &[&str],
) -> bool {
    let Some(access) = props
        .tenant_access(project_id)
        .filter(|a| !a.is_sso_sign_in_awaited)
    else {
        return false;
    };
    let rows = access.permissions.as_slice();
    let names = |row: &&ou_db_pg::UserPermission| permissions.contains(&row.permission.as_str());
    let is_blocked = rows
        .iter()
        .filter(names)
        .any(|row| row.is_block_row() && !row.has_labels());
    let is_allowed = rows.iter().filter(names).any(|row| row.is_allow_row());
    is_allowed && !is_blocked
}

/// Resolves and authenticates the user/API-key caller via `state.auth_resolver`,
/// stripping spoofable identity/permission headers. Fails closed (`401`) whenever
/// auth is required and credentials or `auth_resolver` are absent.
pub(crate) async fn authenticate_user(
    state: &AiState,
    headers: &HeaderMap,
    body: Option<&Map<String, Value>>,
) -> Result<Option<InteractionProps>, AiError> {
    if !state.auth_required() {
        return Ok(None);
    }
    let Some(ref resolver) = state.auth_resolver else {
        return Err(AiError::Unauthorized(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    };
    let mut sanitized = headers.clone();
    for name in SPOOFABLE_HEADERS {
        sanitized.remove(*name);
    }
    if !sanitized.contains_key("projectid") && !sanitized.contains_key("tenantid") {
        if let Some(pid) = headers.get("x-project-id").cloned() {
            sanitized.insert(HeaderName::from_static("projectid"), pid);
        }
    }
    let input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params: HashMap::new(),
        headers: sanitized,
        body: body.cloned(),
    };
    let props = resolve_caller(resolver.as_ref(), &input)
        .await
        .map_err(|refusal| AiError::from(refusal.error))?;
    if props.is_anonymous() {
        return Err(AiError::Unauthorized(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    Ok(Some(props))
}

pub(super) fn authorize_project(
    props: &InteractionProps,
    target_project_id: &str,
    access: PipelineAccess,
) -> Result<(), AiError> {
    if props.is_root || props.is_master_admin {
        if access.is_write() && props.is_read_only_credential {
            return Err(AiError::Forbidden(
                "Read-only credentials cannot perform write operations.".to_string(),
            ));
        }
        return Ok(());
    }
    if access == PipelineAccess::MasterAdmin {
        return Err(AiError::Forbidden(
            "Only master administrators can perform this action.".to_string(),
        ));
    }
    // Project-scoped API keys are pinned to their owning project.
    if props.user_type == UserType::Api {
        if let Some(key_tenant) = props.normalized_tenant_id() {
            if !key_tenant.eq_ignore_ascii_case(target_project_id) {
                return Err(AiError::Forbidden(
                    NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
                ));
            }
        }
    }
    let Some(tenant_access) = props
        .tenant_access(target_project_id)
        .filter(|a| !a.is_sso_sign_in_awaited)
    else {
        return Err(AiError::Forbidden(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    };
    if access.is_write() && props.is_read_only_credential {
        return Err(AiError::Forbidden(
            "Read-only credentials cannot perform write operations.".to_string(),
        ));
    }
    let required: &[&str] = match access {
        PipelineAccess::Read => AI_PIPELINE_READ_PERMISSIONS,
        PipelineAccess::Write => AI_PIPELINE_WRITE_PERMISSIONS,
        PipelineAccess::Billing => &AI_RECHARGE_PERMISSIONS,
        PipelineAccess::MasterAdmin => &[],
        // The route reads its record with the person's own permissions.
        PipelineAccess::MemberRead | PipelineAccess::MemberWrite => return Ok(()),
    };
    let _ = tenant_access;
    if !holds_any_permission(props, target_project_id, required) {
        return Err(AiError::Forbidden(
            "You do not have permission to perform this AI action in this project.".to_string(),
        ));
    }
    Ok(())
}

/// Resolves the required `projectId` (from JSON body and/or authenticated tenant context),
/// rejects cross-tenant body/header mismatches, and enforces project RBAC.
pub(crate) fn require_authorized_project_id(
    body: &Map<String, Value>,
    caller: Option<&InteractionProps>,
    access: PipelineAccess,
) -> Result<String, AiError> {
    let body_pid = opt_str(body, "projectId").map(ToString::to_string);
    let Some(props) = caller else {
        return body_pid.ok_or_else(|| AiError::BadData("projectId is required".to_string()));
    };
    let caller_tid = props.normalized_tenant_id();
    let project_id = match (body_pid, caller_tid) {
        (Some(bp), Some(ct)) if !bp.eq_ignore_ascii_case(&ct) => {
            return Err(AiError::Forbidden(
                NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
            ));
        }
        (Some(bp), _) => bp,
        (None, Some(ct)) => ct,
        (None, None) => return Err(AiError::BadData("projectId is required".to_string())),
    };
    authorize_project(props, &project_id, access)?;
    Ok(project_id)
}

/// Authorizes access when a route targets an optional `projectId` (body or tenant header).
pub(super) fn authorize_optional_project(
    body: Option<&Map<String, Value>>,
    caller: Option<&InteractionProps>,
    access: PipelineAccess,
) -> Result<Option<String>, AiError> {
    let body_pid = body
        .and_then(|b| opt_str(b, "projectId"))
        .map(ToString::to_string);
    let Some(props) = caller else {
        return Ok(body_pid);
    };
    let caller_tid = props.normalized_tenant_id();
    let project_id = match (body_pid, caller_tid) {
        (Some(bp), Some(ct)) if !bp.eq_ignore_ascii_case(&ct) => {
            return Err(AiError::Forbidden(
                NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
            ));
        }
        (Some(bp), _) => Some(bp),
        (None, Some(ct)) => Some(ct),
        (None, None) => None,
    };
    if let Some(ref pid) = project_id {
        authorize_project(props, pid, access)?;
    } else if access.is_write() && props.is_read_only_credential {
        return Err(AiError::Forbidden(
            "Read-only credentials cannot perform write operations.".to_string(),
        ));
    }
    Ok(project_id)
}

/// Enforces tenant isolation and RBAC against an existing resource's owning `project_id`.
pub(crate) fn authorize_resource_project(
    body: Option<&Map<String, Value>>,
    caller: Option<&InteractionProps>,
    resource_project_id: &str,
    access: PipelineAccess,
) -> Result<(), AiError> {
    let Some(props) = caller else {
        return Ok(());
    };
    if let Some(bp) = body.and_then(|b| opt_str(b, "projectId")) {
        if !bp.eq_ignore_ascii_case(resource_project_id) {
            return Err(AiError::Forbidden(
                NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
            ));
        }
    }
    authorize_project(props, resource_project_id, access)
}

/// Returns the authoritative acting user ID: authenticated `props.user_id` when
/// auth is active (ignoring client-supplied `body["userId"]`), or `body["userId"]`
/// only in unauthenticated unit-test mode.
pub(super) fn effective_user_id(
    body: &Map<String, Value>,
    caller: Option<&InteractionProps>,
) -> Option<String> {
    match caller {
        Some(props) => props.user_id.clone(),
        None => opt_str(body, "userId").map(ToString::to_string),
    }
}

/// Constant-time comparison of two strings via their fixed-length SHA-256 hex digests.
pub(super) fn constant_time_secret_eq(a: &str, b: &str) -> bool {
    let da = sha256_hex(a);
    let db = sha256_hex(b);
    let mut diff: u8 = 0;
    for (ba, bb) in da.as_bytes().iter().zip(db.as_bytes().iter()) {
        diff |= std::hint::black_box(*ba ^ *bb);
    }
    std::hint::black_box(diff) == 0
}

/// Verifies an AI agent key in constant time against a stored plaintext or SHA-256 hex key.
pub(super) fn verify_ai_agent_key(presented: &str, stored_hash_or_plain: &str) -> bool {
    if presented.is_empty() || stored_hash_or_plain.is_empty() {
        return false;
    }
    let hashed = sha256_hex(presented);
    let matches_hash = constant_time_secret_eq(&hashed, stored_hash_or_plain);
    let matches_plain = constant_time_secret_eq(presented, stored_hash_or_plain);
    matches_hash | matches_plain
}

pub(super) fn extract_agent_field(
    headers: &HeaderMap,
    body: Option<&Map<String, Value>>,
    header_names: &[&str],
    body_names: &[&str],
) -> Option<String> {
    for &h in header_names {
        if let Some(val) = headers
            .get(h)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val.to_string());
        }
    }
    if let Some(b) = body {
        for &k in body_names {
            if let Some(val) = opt_str(b, k) {
                return Some(val.to_string());
            }
        }
    }
    None
}

/// The address a code-fix request is attributed to (`WrongKeyLimit.getClientIp`): the one the
/// proxies `TRUSTED_PROXY_HOPS` counts wrote, else the connection's, else "unknown", which every
/// caller that cannot be placed shares.
pub(crate) struct AgentClient(String);

impl FromRequestParts<Arc<AiState>> for AgentClient {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &Arc<AiState>,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|info| info.0.ip());
        Ok(Self(
            state
                .agent_client_ip
                .resolve(&parts.headers, peer)
                .unwrap_or_else(|| "unknown".to_string()),
        ))
    }
}

/// A client refused for the different wrong keys it sent for one AI agent or Runner: 429,
/// when it may try again in `Retry-After`, and what to do (`WrongComponentKeyLimit.answerRefusal`).
pub(super) fn wrong_agent_keys_refusal(refusal: &WrongKeyRefusal) -> AiError {
    AiError::TooManyRequestsRetryAfter {
        message: ComponentKeyKind::Agent.refusal_message().to_string(),
        retry_after_seconds: refusal.retry_after_seconds,
    }
}

/// Authenticates `/api/ai-agent*` callers with constant-time key verification
/// against `"AIAgent"` (project-scoped legacy agents) and `"Runner"` (project
/// or global Runners), rejecting shipped default keys and retired global
/// `"AIAgent"` rows (`CodeFixAgentAuth.ts`, `#14097`).
///
/// A client may present only so many different wrong keys for one agent or Runner
/// (`WrongComponentKeyLimit`, counted with the Runner routes' count): after that, its requests
/// for it are refused until its window ends, whichever key they carry, before either registry
/// is read. A wrong key is counted only for an AI agent, or a Runner that may take code-fix
/// work: one that may not proves nothing here, whatever key it sends, so these routes answer
/// every key of it alike.
pub(super) async fn authenticate_ai_agent(
    state: &AiState,
    client: &AgentClient,
    headers: &HeaderMap,
    body: Option<&Map<String, Value>>,
) -> Result<Option<AiAgentRecord>, AiError> {
    if !state.auth_required() {
        return Ok(None);
    }
    let agent_id = extract_agent_field(
        headers,
        body,
        &["x-ai-agent-id", "x-agent-id"],
        &["aiAgentId", "agentId"],
    );
    let agent_key = extract_agent_field(
        headers,
        body,
        &["x-ai-agent-key", "x-agent-key"],
        &["aiAgentKey", "agentKey"],
    );
    let (Some(agent_id), Some(agent_key)) = (agent_id, agent_key) else {
        return Err(AiError::Unauthorized(
            "aiAgentId and aiAgentKey are required.".to_string(),
        ));
    };
    if ou_config::setup::is_shipped_secret_value(Some(&agent_key)) {
        return Err(AiError::Unauthorized(
            "aiAgentKey is a value the OneUptime repository ships, which is public, so it is refused."
                .to_string(),
        ));
    }
    let check = state
        .wrong_keys
        .check_before_lookup(ComponentKeyKind::Agent, &client.0, &agent_id)
        .await
        .map_err(|refusal| wrong_agent_keys_refusal(&refusal))?;
    let agent = state.pipeline_store.get_ai_agent(&agent_id).await?;
    let agent_exists = agent.is_some();
    let right_agent = agent.filter(|agent| verify_ai_agent_key(&agent_key, &agent.key));
    let runner = if right_agent.is_some() {
        None
    } else {
        state
            .pipeline_store
            .get_runner_for_code_fix(&agent_id)
            .await?
    };
    let exists = agent_exists || runner.is_some();
    let right_runner = runner.filter(|runner| verify_ai_agent_key(&agent_key, &runner.key));
    let is_key_right = right_agent.is_some() || right_runner.is_some();
    if let Some(refusal) = state
        .wrong_keys
        .check_component_key(
            &check,
            Some(&agent_key),
            is_key_right,
            || async move { exists },
        )
        .await
    {
        return Err(wrong_agent_keys_refusal(&refusal));
    }
    if let Some(agent) = right_agent {
        if agent.project_id.is_none() {
            return Err(AiError::Unauthorized(
                "Global AI agents are retired; configure a global Runner instead.".to_string(),
            ));
        }
        return Ok(Some(agent));
    }
    if let Some(runner) = right_runner {
        return Ok(Some(runner));
    }
    Err(AiError::Unauthorized(
        "Invalid aiAgentId or aiAgentKey.".to_string(),
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CodeFixRunAccess {
    /// Reading task details, repositories, tokens, LLM completions, telemetry tools,
    /// or posting reviews: only permitted while the run is actively held (`Running`).
    Work,
    /// Reporting progress logs, opened pull requests, or final task status: permitted
    /// for any run claimed by this identity (including retried terminal reports).
    Report,
}

pub(super) fn authorize_agent_project(
    agent: Option<&AiAgentRecord>,
    requested_project: Option<&str>,
) -> Result<Option<String>, AiError> {
    let Some(agent) = agent else {
        return Ok(requested_project.map(ToString::to_string));
    };
    if agent.is_global_runner() {
        return Ok(requested_project.map(ToString::to_string));
    }
    let Some(ref owned_project) = agent.project_id else {
        return Err(AiError::Forbidden(
            "AI agent is not bound to a project.".to_string(),
        ));
    };
    if let Some(req_pid) = requested_project {
        if !req_pid.eq_ignore_ascii_case(owned_project) {
            return Err(AiError::Forbidden(
                "AI agent is not authorized for this project.".to_string(),
            ));
        }
    }
    Ok(Some(owned_project.clone()))
}

/// Enforces `CodeFixAgentAuth.deniesAccessToRun`: every worker (including a
/// global Runner) may only act on a run it claimed, within a project it may
/// serve, and for `Work` endpoints only while the run is `Running` / `InProgress`.
pub(super) fn authorize_agent_run(
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
    access: CodeFixRunAccess,
) -> Result<(), AiError> {
    authorize_agent_project(agent, Some(&run.project_id))?;
    let Some(agent) = agent else {
        return Ok(());
    };
    // Node's `CodeFixAgentAuth.isRunClaimedBy`: a worker acts only for the run it claimed - the
    // claim writes its id on the run - never for one still waiting or one another worker holds.
    let is_claimed_by_agent = run
        .ai_agent_id
        .as_deref()
        .is_some_and(|owner| owner.eq_ignore_ascii_case(&agent.id));
    if !is_claimed_by_agent {
        return Err(AiError::Forbidden(
            "AI agent is not authorized for this run.".to_string(),
        ));
    }
    if access == CodeFixRunAccess::Work
        && !run.status.eq_ignore_ascii_case("Running")
        && !run.status.eq_ignore_ascii_case("InProgress")
    {
        return Err(AiError::Forbidden(
            "AI agent may only access active Running tasks.".to_string(),
        ));
    }
    Ok(())
}

/// Performs real DNS resolution and SSRF policy validation (`SsrfPolicy` +
/// `PinnedDnsResolver`) on an external MCP server or LLM provider URL, blocking
/// loopback, link-local, metadata, and (unless `allow_private` is authorized)
/// RFC 1918 private addresses.
pub(super) async fn validate_ssrf_url(
    dns: &dyn DnsLookup,
    raw_url: &str,
    allow_private: bool,
    label: &str,
) -> Result<PinnedDnsResolver, AiError> {
    let policy = build_llm_ssrf_policy(allow_private, Vec::new());
    let parsed =
        Url::parse(raw_url).map_err(|e| AiError::BadData(format!("{label} blocked: {e}")))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !policy.allowed_protocols.iter().any(|p| p == &scheme) {
        return Err(AiError::BadData(format!(
            "{label} blocked: disallowed protocol '{scheme}'"
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| AiError::BadData(format!("{label} blocked: URL missing host")))?;
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    policy.validate_hostname(bare_host).map_err(|e| {
        AiError::BadData(format!(
            "{label} blocked: {}",
            scrub_internal_addresses(&e.to_string())
        ))
    })?;
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved_ips: Vec<IpAddr> = if let Ok(ip) = bare_host.parse::<IpAddr>() {
        vec![ip]
    } else {
        dns.resolve(bare_host, port).await.map_err(|e| {
            AiError::BadData(format!(
                "{label} blocked: DNS resolution failed ({})",
                scrub_internal_addresses(&e.to_string())
            ))
        })?
    };
    policy
        .validate_url_and_ips(raw_url, &resolved_ips)
        .map_err(|e| {
            AiError::BadData(format!(
                "{label} blocked: {}",
                scrub_internal_addresses(&e.to_string())
            ))
        })?;
    Ok(PinnedDnsResolver::new(bare_host, resolved_ips))
}
