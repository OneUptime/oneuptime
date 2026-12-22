//! Why one of OneUptime AI's tools did not run (Node's `ToolCallOutcome`), and the status code an
//! MCP client is told it with (`outcomeToApiError`).

use ou_ai::{RedactionOptions, ToolResultSerializer};
use ou_analytics_api::AnalyticsApiError;
use ou_db_ch::ClickHouseError;
use ou_db_pg::DbError;
use ou_wire::ExceptionCode;

use crate::api_client::McpApiResponse;
use crate::catalog::McpToolFailure;

/// Who or what refused a tool (Node's `AIToolRefusal`), when it was not its arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The caller may not: no permission it needs, a team's block, a record that is not theirs,
    /// or a product switched off on this server.
    NotAllowed,
    /// The project's plan does not include it.
    Plan,
}

/// A tool that did not run, or failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolError {
    /// What went wrong, in the words the agent reads.
    pub(crate) message: String,
    /// Who or what refused it; none for a mistake in its arguments, or a failure.
    pub(crate) refusal: Option<Refusal>,
}

impl ToolError {
    /// Arguments the tool cannot run with (`BadDataException`), or a read that failed.
    pub(crate) fn bad_data(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            refusal: None,
        }
    }

    /// A tool the caller may not run (`NotAuthorizedException`).
    pub(crate) fn not_allowed(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            refusal: Some(Refusal::NotAllowed),
        }
    }

    /// Whether the caller may not do it, rather than a mistake, a failure or their plan.
    pub(crate) fn is_not_allowed(&self) -> bool {
        self.refusal == Some(Refusal::NotAllowed)
    }

    /// What a route that refused the tool's read answered: 402 is the plan's refusal, and 403 and
    /// OneUptime's 422 the caller's permissions'.
    pub(crate) fn from_route(response: &McpApiResponse) -> Self {
        let refusal = match response.status {
            402 => Some(Refusal::Plan),
            403 | 422 => Some(Refusal::NotAllowed),
            _ => None,
        };
        Self {
            message: response.error_message(),
            refusal,
        }
    }
}

/// A read of the records that failed: a refused permission and a plan's refusal are told apart
/// from any other failure, as Node's toolbox told them (`NotAuthorizedException`,
/// `PaymentRequiredException`).
impl From<DbError> for ToolError {
    fn from(error: DbError) -> Self {
        let refusal = match error {
            DbError::NotAuthorized(_) => Some(Refusal::NotAllowed),
            DbError::PaymentRequired(_) => Some(Refusal::Plan),
            _ => None,
        };
        Self {
            message: error.to_string(),
            refusal,
        }
    }
}

/// A read of the telemetry that failed, or was refused. What went wrong in the store is kept in the
/// log: its words name the database and the query.
impl From<AnalyticsApiError> for ToolError {
    fn from(error: AnalyticsApiError) -> Self {
        match error {
            AnalyticsApiError::NotAuthorized(message)
            | AnalyticsApiError::NotAuthenticated(message) => Self::not_allowed(message),
            AnalyticsApiError::Refused(ExceptionCode::PaymentRequiredException, message) => Self {
                message,
                refusal: Some(Refusal::Plan),
            },
            AnalyticsApiError::Internal(detail) => {
                tracing::error!(error = %detail, "a read of the telemetry for an MCP tool failed");
                Self::bad_data("The telemetry could not be read. Try again in a moment.")
            }
            other => Self::bad_data(other.to_string()),
        }
    }
}

impl From<ClickHouseError> for ToolError {
    fn from(error: ClickHouseError) -> Self {
        AnalyticsApiError::from(error).into()
    }
}

/// As an MCP client is told it (`outcomeToApiError`): its words redacted, with 402 for a plan's
/// refusal, 403 for the caller's, and 400 for anything else.
impl From<ToolError> for McpToolFailure {
    fn from(error: ToolError) -> Self {
        let message = match error.message.trim() {
            "" => "Tool execution failed.",
            message => message,
        };
        Self {
            message: ToolResultSerializer::redact_and_omit_embedded_data(
                message,
                RedactionOptions::default(),
            )
            .text,
            status_code: Some(match error.refusal {
                Some(Refusal::Plan) => 402,
                Some(Refusal::NotAllowed) => 403,
                None => 400,
            }),
            details: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_refusal_keeps_the_status_code_node_gave_it() {
        for (error, status) in [
            (ToolError::bad_data("traceId is required."), 400),
            (ToolError::not_allowed("Not yours."), 403),
            (
                DbError::PaymentRequired("Growth plan.".to_owned()).into(),
                402,
            ),
            (DbError::NotAuthorized("No.".to_owned()).into(), 403),
            (DbError::Database("gone".to_owned()).into(), 400),
        ] {
            let failure = McpToolFailure::from(error.clone());
            assert_eq!(failure.status_code, Some(status), "{error:?}");
            assert_eq!(failure.details, None);
        }
        let route = |status| {
            let response = McpApiResponse {
                status,
                body: json!({"message": "No permission."}),
            };
            McpToolFailure::from(ToolError::from_route(&response)).status_code
        };
        assert_eq!(route(402), Some(402));
        assert_eq!(route(422), Some(403));
        assert_eq!(route(400), Some(400));
        assert_eq!(route(500), Some(400));
    }

    #[test]
    fn a_failures_words_are_redacted_and_never_empty() {
        let failure = McpToolFailure::from(ToolError::bad_data("no user ana@example.com"));
        assert_eq!(failure.message, "no user [redacted-email]");
        let failure = McpToolFailure::from(ToolError::bad_data("  "));
        assert_eq!(failure.message, "Tool execution failed.");
    }
}
