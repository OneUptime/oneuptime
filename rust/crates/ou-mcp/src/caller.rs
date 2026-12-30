//! Who a hand-written tool runs as (Node's `resolveClosedLoopContext` and
//! `resolveSreToolContext`): a project's API key, or a client signed in to a project, with the
//! permissions it has there now - never the Master API Key, never across projects, never
//! blocked. A refusal carries the status code Node gave it (`OneUptimeApiError`).

use http::{HeaderMap, HeaderName, HeaderValue};
use ou_base_api::{authenticate_request, AuthRequestInput, AuthResolver, ResolvedApiKey};
use ou_db_pg::{DbError, InteractionProps};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use uuid::Uuid;

use crate::api_calls::credential_headers;
use crate::catalog::{McpToolFailure, ToolExecutionContext};

/// What a read-only connection is told of a tool that makes changes (`resolveClosedLoopContext`).
pub const READ_ONLY_CONNECTION_REFUSAL: &str = "This connection was authorized as read-only, and this tool makes changes. The user must authorize read and write access to use it.";

/// What `encodeURIComponent` leaves as it is: letters, digits and `-_.!~*'()`.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// The tools a caller is resolved for: their name in the words of a refusal, and whether they
/// make changes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ToolFamily {
    /// As in "... is required to run closed-loop MCP tools."
    pub(crate) tools: &'static str,
    /// As in "Closed-loop MCP tools must be scoped to a single project."
    pub(crate) subject: &'static str,
    /// Whether a read-only credential is refused.
    pub(crate) makes_changes: bool,
}

/// Who a tool runs as: the project, the caller's permissions there as OneUptime's routes take
/// them, and the credential its requests are sent with.
#[derive(Debug)]
pub(crate) struct ToolCaller {
    pub(crate) project_id: String,
    pub(crate) props: InteractionProps,
    pub(crate) headers: Vec<(String, String)>,
}

/// The caller of one of `family`'s tools: neither it nor its project blocked, with the write
/// access a tool that makes changes needs, in one project, and as no server admin.
pub(crate) async fn resolve_caller(
    auth: &dyn AuthResolver,
    ctx: &ToolExecutionContext,
    family: ToolFamily,
) -> Result<ToolCaller, McpToolFailure> {
    let no_credential = || {
        refusal(
            401,
            format!(
                "API key or OAuth sign-in is required to run {}.",
                family.tools
            ),
        )
    };
    let headers = credential_headers(ctx).map_err(|_| no_credential())?;
    let project_id = if ctx.is_oauth {
        if family.makes_changes && !ctx.can_write {
            return Err(refusal(403, READ_ONLY_CONNECTION_REFUSAL));
        }
        let (Some(project_id), Some(user_id)) = (
            nonblank(ctx.project_id.as_deref()),
            nonblank(ctx.user_id.as_deref()),
        ) else {
            return Err(refusal(
                401,
                "The OAuth sign-in is missing project or user context.",
            ));
        };
        if auth
            .is_user_blocked(user_id)
            .await
            .map_err(caller_failure)?
        {
            return Err(refusal(401, "Your user account has been blocked."));
        }
        project_id.to_owned()
    } else {
        // A project's API key (`ApiKeyService.findApiKey`): the Master API Key is none, and a
        // key of a plan that has no API keys is refused with its 402 (`PlanCutoffCredentialAccess`).
        let invalid = || refusal(401, "Invalid API Key.");
        let key = ctx
            .api_key
            .as_deref()
            .map(js_trim)
            .and_then(parse_node_uuid)
            .ok_or_else(invalid)?;
        match auth.resolve_api_key(key).await.map_err(caller_failure)? {
            Some(ResolvedApiKey::Project {
                is_read_only: true, ..
            }) if family.makes_changes => return Err(refusal(403, READ_ONLY_CONNECTION_REFUSAL)),
            Some(ResolvedApiKey::Project { project_id, .. }) => project_id,
            _ => return Err(invalid()),
        }
    };
    let project_id = project_id.to_ascii_lowercase();
    let blocked = auth
        .get_project(&project_id)
        .await
        .map_err(caller_failure)?
        .is_some_and(|project| project.is_blocked);
    if blocked {
        return Err(refusal(403, "This project has been blocked."));
    }
    // The caller's permissions as the routes take them: its teams, its labels, its plan.
    let request = AuthRequestInput {
        headers: header_map(&headers).ok_or_else(no_credential)?,
        ..AuthRequestInput::default()
    };
    let mut props = authenticate_request(auth, &request)
        .await
        .map_err(caller_failure)?;
    // A tool that only reads can never write, whatever its caller may.
    props.is_read_only_credential |= !family.makes_changes;
    let caller = ToolCaller {
        project_id,
        props,
        headers,
    };
    assert_scoped(&caller, family)?;
    Ok(caller)
}

/// A hand-written tool runs in one project, as no server admin, and with write access when it
/// makes changes (`assertScopedClosedLoopContext`, `assertScopedSingleTenantContext`).
fn assert_scoped(caller: &ToolCaller, family: ToolFamily) -> Result<(), McpToolFailure> {
    let props = &caller.props;
    let subject = family.subject;
    if props.is_root || props.is_master_admin {
        return Err(refusal(
            403,
            format!("{subject} cannot execute with root or master-admin privileges."),
        ));
    }
    if props.is_multi_tenant_request {
        return Err(refusal(
            403,
            format!("{subject} must be scoped to a single project."),
        ));
    }
    let tenant = props.tenant_id.as_deref().map(str::to_ascii_lowercase);
    if caller.project_id.is_empty() || tenant.as_deref() != Some(caller.project_id.as_str()) {
        return Err(refusal(
            403,
            format!("{subject} require a valid single-project tenant scope."),
        ));
    }
    if family.makes_changes && props.is_read_only_credential {
        return Err(refusal(
            403,
            "This connection was authorized as read-only, and this tool makes changes.",
        ));
    }
    Ok(())
}

/// `text` when it holds more than white space.
fn nonblank(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// The credential headers as a request carries them; none when one cannot be sent.
pub(crate) fn header_map(headers: &[(String, String)]) -> Option<HeaderMap> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        map.append(
            HeaderName::from_bytes(name.as_bytes()).ok()?,
            HeaderValue::from_str(value).ok()?,
        );
    }
    Some(map)
}

/// What telling the caller apart failed with. A refusal keeps its status code - a plan that has
/// no API keys its 402 (`PlanCutoffCredentialAccess`), a former member its 401; a failure of
/// the database's has none, as Node told an error that was not the API's.
fn caller_failure(error: DbError) -> McpToolFailure {
    match error {
        DbError::Database(_)
        | DbError::DatabaseRefusal(_)
        | DbError::ServiceUnavailable(_)
        | DbError::QueryTimeout(_) => McpToolFailure::from(error.to_string()),
        refused => refusal(status_of(&refused), refused.to_string()),
    }
}

/// A refusal with the status code Node gave it (`OneUptimeApiError`).
pub(crate) fn refusal(status: u16, message: impl Into<String>) -> McpToolFailure {
    McpToolFailure {
        message: message.into(),
        status_code: Some(status),
        details: None,
    }
}

/// The status code `mapErrorToApiError` gives an error of the server's: a refused permission
/// 403, any other the code of its kind.
pub(crate) fn status_of(error: &DbError) -> u16 {
    match error {
        DbError::NotAuthorized(_) => 403,
        other => other.http_status(),
    }
}

/// A UUID as `ObjectID.isValidUUID` takes one: hyphenated, of either case.
pub(crate) fn parse_node_uuid(text: &str) -> Option<Uuid> {
    let well_formed = text.len() == 36
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    well_formed.then(|| Uuid::parse_str(text).ok()).flatten()
}

/// JavaScript's `String.prototype.trim`.
pub(crate) fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// JavaScript's `encodeURIComponent`.
pub(crate) fn encode_uri_component(text: &str) -> String {
    utf8_percent_encode(text, URI_COMPONENT).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_base_api::InMemoryAuthResolver;

    #[tokio::test]
    async fn resolve_caller_refuses_missing_credentials_with_401() {
        let auth = InMemoryAuthResolver::new("caller-test");
        let family = ToolFamily {
            tools: "closed-loop MCP tools",
            subject: "Closed-loop MCP tools",
            makes_changes: true,
        };
        let err = resolve_caller(&auth, &ToolExecutionContext::default(), family)
            .await
            .err();
        assert_eq!(err.as_ref().and_then(|e| e.status_code), Some(401));
        assert!(
            err.as_ref()
                .is_some_and(|e| e.message.contains("API key or OAuth sign-in is required")),
            "{err:?}"
        );
    }
}
