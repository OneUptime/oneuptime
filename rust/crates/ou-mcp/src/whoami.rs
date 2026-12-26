//! `oneuptime_whoami` (Node's `WorkflowTools.whoami`): which project a caller's credential is
//! for, and for a client that signed in, as whom and with what access.

use crate::api_calls::{accepted, assert_key_is_accepted, credential_headers};
use crate::api_client::McpApiClient;
use crate::catalog::{
    not_run_message, static_tool, McpToolAccess, McpToolDescriptor, McpToolFailure,
    ToolExecutionContext,
};
use ou_wire::ExceptionCode;
use serde_json::{json, Value};

pub(crate) const WHOAMI_TOOL_NAME: &str = "oneuptime_whoami";

pub(crate) fn whoami_tool_descriptor() -> McpToolDescriptor {
    static_tool(
        WHOAMI_TOOL_NAME,
        "Who Am I",
        "Get the project your credentials belong to (ID and name), and - when signed in with OAuth - who you are signed in as and whether you may make changes. Call this first to understand your context. Note: create tools infer projectId from your credentials automatically, so you never need to pass it.",
        McpToolAccess::Read,
        json!({ "type": "object", "properties": {}, "additionalProperties": false }),
    )
}

/// The project a credential is for, read as its holder: a project's key and a sign-in see their
/// own.
pub(crate) async fn whoami(
    api: Option<&dyn McpApiClient>,
    ctx: &ToolExecutionContext,
) -> Result<Value, McpToolFailure> {
    assert_key_is_accepted(ctx)?;
    let headers = credential_headers(ctx)?;
    let api = api.ok_or_else(|| not_run_message(WHOAMI_TOOL_NAME))?;
    let request = json!({
        "query": {},
        "select": { "_id": true, "name": true },
        "skip": 0,
        "limit": 10,
    });
    let answer = api
        .post_json("/api/project/get-list", request, &headers)
        .await?;
    let projects = match (accepted(answer), own_project(ctx)) {
        (Ok(found), _) => found["data"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|project| json!({ "projectId": project["_id"], "projectName": project["name"] }))
            .collect(),
        // Who may not read the project works in it all the same, and needs its ID.
        (Err(refused), Some(project)) if is_not_permitted(&refused) => vec![project],
        (Err(refused), _) => return Err(refused),
    };
    Ok(whoami_answer(ctx, &projects))
}

fn is_not_permitted(refused: &McpToolFailure) -> bool {
    refused.status_code == Some(ExceptionCode::NotAuthorizedException.http_status())
}

/// The project the credential was given for, without the name its holder may not read.
pub(crate) fn own_project(ctx: &ToolExecutionContext) -> Option<Value> {
    let id = ctx.project_id.as_deref()?;
    Some(json!({ "projectId": id, "projectName": null }))
}

pub(crate) fn whoami_answer(ctx: &ToolExecutionContext, projects: &[Value]) -> Value {
    let mut answer = json!({
        "success": true,
        "operation": WHOAMI_TOOL_NAME,
        "projects": projects,
    });
    if !ctx.is_oauth {
        answer["message"] = json!(match projects {
            [] => "No project visible to this API key — it may lack read permission on Project.",
            _ => "These are the project(s) your API key can access. projectId is inferred automatically on create operations.",
        });
        return answer;
    }
    let message = match projects {
        [] => "You are signed in with OAuth, but this user cannot read the project - their teams may not grant read permission on Project.",
        _ => "You are signed in with OAuth and act as this OneUptime user in the project above, with that user's permissions. projectId is inferred automatically on create operations.",
    };
    let (access, note) = match ctx.can_write {
        true => ("read-and-write", ""),
        false => ("read-only", " This connection is read-only: tools that create, update, delete, acknowledge or resolve will be refused until the user authorizes read and write access."),
    };
    let client = ctx.mcp_client_name.as_deref();
    answer["authentication"] = json!("oauth");
    answer["signedInAs"] = json!({ "email": ctx.user_email, "name": ctx.user_name });
    answer["client"] = json!(client.filter(|name| !name.is_empty()));
    answer["access"] = json!(access);
    answer["message"] = json!(format!("{message}{note}"));
    answer
}
