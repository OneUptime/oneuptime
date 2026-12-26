//! What the tools that read and write records and telemetry share when they call the server's
//! own API (Node's `OneUptimeApiService`): the caller's credential, a refusal's status code and
//! answer, and what that code means for an agent.

use crate::api_client::{McpApiClient, McpApiResponse};
use crate::catalog::{McpToolFailure, ToolExecutionContext};
use crate::tool_inputs::is_filter_problem;
use serde_json::{json, Map, Value};

/// How the API words a read refused for a column the caller may not read: "You do not have
/// permissions to select on - <column>." (`SELECT_PERMISSION_ERROR_REGEX`).
const SELECT_REFUSAL_MARKER: &str = "permissions to select on";

/// What an agent is told to do after a filter the API would not read was refused.
pub const FILTER_PROBLEM_SUGGESTION: &str = "Write the filter again and retry. oneuptime_describe_resource lists each field's operators and how each is written.";

/// How many columns a read is sent again without (`MAX_SELECT_PERMISSION_RETRIES`).
const MAX_SELECT_COLUMN_RETRIES: usize = 10;

/// The headers a request is sent as the caller with (`McpCredential.getApiHeaders`): an API
/// key as it came, a client that signed in as its delegation token.
pub(crate) fn credential_headers(
    ctx: &ToolExecutionContext,
) -> Result<Vec<(String, String)>, String> {
    if ctx.is_oauth {
        if let Some(token) = ctx.delegation_token.as_deref().filter(|t| !t.is_empty()) {
            return Ok(vec![(
                ou_base_api::HEADER_MCP_DELEGATION.to_owned(),
                token.to_owned(),
            )]);
        }
    } else if let Some(key) = ctx.api_key.as_deref().filter(|k| !k.is_empty()) {
        return Ok(vec![(ou_wire::HEADER_API_KEY.to_owned(), key.to_owned())]);
    }
    // `validateCredential`.
    Err("API key is required. Please provide x-api-key header in your request.".to_owned())
}

/// Refuses a call that came with a key this server refused, as it did. A route says 400 of a
/// wrong key, which sends an agent looking for a mistake in its call.
pub(crate) fn assert_key_is_accepted(ctx: &ToolExecutionContext) -> Result<(), McpToolFailure> {
    let Some((status, message)) = &ctx.api_key_refusal else {
        return Ok(());
    };
    Err(McpToolFailure::from_api(
        format!("API request failed: {status} - {message}"),
        *status,
        json!({ "error": message }),
    ))
}

/// What a route answered, or its refusal (`OneUptimeApiError`).
pub(crate) fn accepted(response: McpApiResponse) -> Result<Value, McpToolFailure> {
    if response.is_success() {
        return Ok(response.body);
    }
    let message = format!(
        "API request failed: {} - {}",
        response.status,
        response.error_message()
    );
    Err(McpToolFailure::from_api(
        message,
        response.status,
        response.body,
    ))
}

/// Sends a read, and - while the API refuses it for a column the select names that the caller
/// may not read - sends it again without that column, up to ten times
/// (`makeApiRequestWithSelectRetry`).
pub(crate) async fn read_with_select_retry(
    api: &dyn McpApiClient,
    path: &str,
    mut body: Map<String, Value>,
    sort_order: &[String],
    headers: &[(String, String)],
) -> Result<Value, McpToolFailure> {
    let mut attempt = 0usize;
    loop {
        let response = api
            .post_list(path, Value::Object(body.clone()), sort_order, headers)
            .await?;
        let failure = match accepted(response) {
            Ok(answer) => return Ok(answer),
            Err(failure) => failure,
        };
        let column = (attempt < MAX_SELECT_COLUMN_RETRIES)
            .then(|| refused_column(&failure.message))
            .flatten();
        let dropped = match (column, body.get_mut("select")) {
            (Some(column), Some(Value::Object(select))) => select.remove(column).map(|_| column),
            _ => None,
        };
        let Some(column) = dropped else {
            return Err(failure);
        };
        attempt += 1;
        tracing::warn!(
            column = %column,
            attempt,
            "the caller may not read a column; reading again without it"
        );
    }
}

/// The column a refusal names, as `/permissions to select on\s*-\s*([A-Za-z0-9_]+)/` reads it.
fn refused_column(message: &str) -> Option<&str> {
    let at = message.find(SELECT_REFUSAL_MARKER)?;
    let rest = message[at + SELECT_REFUSAL_MARKER.len()..].trim_start();
    let rest = rest.strip_prefix('-')?.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// What an agent is told to do after a tool that calls the API failed, when the default would
/// mislead (`buildErrorResult`): the filter to write again, or what the status the API refused
/// the request with means.
pub(crate) fn suggestion_for_failure(
    failure: &McpToolFailure,
    is_oauth: bool,
) -> Option<&'static str> {
    if is_filter_problem(&failure.message) {
        return Some(FILTER_PROBLEM_SUGGESTION);
    }
    let status = failure.status_code?;
    Some(suggestion_for_status(status, is_oauth))
}

/// What a refused request's status code means for the agent (`getSuggestionForStatusCode`).
pub fn suggestion_for_status(status: u16, is_oauth: bool) -> &'static str {
    match status {
        400 => "The request was invalid. Check required parameters and value formats against the tool's input schema; the details field usually names the offending field. oneuptime_describe_resource lists a resource's fields and how to filter on them.",
        401 if is_oauth => "The sign-in was not accepted for this request. The user may have left the project or been blocked; ask them to connect this MCP client again.",
        401 => "The API key was rejected. Verify the key is correct and not expired (sent via the x-api-key header).",
        402 => "The project's billing does not allow this, and the error says why: a plan the project is not on, an unpaid subscription, or a balance to add. Do not retry: ask a Project Owner to resolve it in Project Settings > Billing and Invoices > Billing.",
        403 if is_oauth => "The signed-in user lacks permission for this operation in this project. Ask a Project Admin to grant their team the relevant permission.",
        403 => "The API key lacks permission for this operation. Ask a Project Admin to grant the relevant permission to the key.",
        404 => "The resource was not found. Use the corresponding list tool to find valid IDs.",
        429 => "Rate limited. Wait a moment and retry.",
        _ => "Use 'oneuptime_help' for guidance on available tools and workflows.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;

    /// A route that refuses a read for the first of these columns it names.
    #[derive(Debug)]
    struct Unreadable(Vec<String>);

    #[async_trait]
    impl McpApiClient for Unreadable {
        async fn post_json(
            &self,
            _path: &str,
            body: Value,
            _headers: &[(String, String)],
        ) -> Result<McpApiResponse, String> {
            let mut columns = self.0.iter();
            Ok(
                match columns.find(|column| body["select"][*column] == true) {
                    Some(column) => McpApiResponse {
                        status: 422,
                        body: json!({ "message": format!("You do not have permissions to select on - {column}. You need one of these permissions: Project Owner") }),
                    },
                    None => McpApiResponse {
                        status: 200,
                        body: body["select"].clone(),
                    },
                },
            )
        }
    }

    #[tokio::test]
    async fn a_read_goes_on_without_the_columns_its_caller_may_not_read() -> Result<(), String> {
        let columns = |count: usize| -> Vec<String> {
            (0..count).map(|number| format!("secret{number}")).collect()
        };
        let read = |unreadable: Vec<String>| async move {
            let mut select = Map::from_iter([("title".to_owned(), json!(true))]);
            select.extend(unreadable.iter().map(|name| (name.clone(), json!(true))));
            let body = Map::from_iter([("select".to_owned(), Value::Object(select))]);
            let route = Unreadable(unreadable);
            read_with_select_retry(&route, "/api/incident/get-list", body, &[], &[]).await
        };
        for unreadable in [columns(0), columns(10)] {
            let answer = read(unreadable).await.map_err(|failure| failure.message)?;
            assert_eq!(answer, json!({ "title": true }));
        }
        // The eleventh is what the read is refused for.
        let refused = read(columns(11)).await.err().ok_or("answered")?;
        assert_eq!(refused.status_code, Some(422));
        assert_eq!(refused_column(&refused.message), Some("secret10"));
        Ok(())
    }

    #[test]
    fn a_refusal_names_the_column_it_was_refused_for() {
        assert_eq!(
            refused_column("API request failed: 403 - You do not have permissions to select on - retentionDate. Ask your admin."),
            Some("retentionDate")
        );
        assert_eq!(
            refused_column("permissions to select on-body"),
            Some("body")
        );
        assert_eq!(refused_column("You do not have permissions to read"), None);
    }

    #[test]
    fn a_failure_is_told_what_its_status_means() {
        let refused = McpToolFailure::from_api(
            "API request failed: 403 - Forbidden".to_owned(),
            403,
            json!({ "message": "Forbidden" }),
        );
        assert_eq!(
            suggestion_for_failure(&refused, false),
            Some("The API key lacks permission for this operation. Ask a Project Admin to grant the relevant permission to the key.")
        );
        assert_eq!(
            suggestion_for_failure(&refused, true),
            Some("The signed-in user lacks permission for this operation in this project. Ask a Project Admin to grant their team the relevant permission.")
        );
        // A failure no route answered has no status to explain: the default suggestion stands.
        let invalid = McpToolFailure::from("Invalid date for 'x'".to_owned());
        assert_eq!(suggestion_for_failure(&invalid, false), None);
        // What a route answered is kept whole; an answer of nothing is no details.
        assert_eq!(refused.details, Some(json!({ "message": "Forbidden" })));
        assert_eq!(
            McpToolFailure::from_api(
                "API request failed: 500 - status 500".to_owned(),
                500,
                Value::Null
            )
            .details,
            None
        );
    }
}
