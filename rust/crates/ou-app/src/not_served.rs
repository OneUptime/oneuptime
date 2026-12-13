//! The CRUD routes this server does not serve yet. Until it serves a table as
//! Node does, `ou_base_api::BaseApiRouter`'s routes for the table answer as
//! Node answers a request it refuses: 400, saying the table is not served by
//! this OneUptime server yet. A table leaves [`NOT_SERVED_TABLES`] when this
//! server serves it.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_schema_ir::find_pg_table;
use ou_wire::error::{build_error_response, ErrorField, ExceptionCode};
use serde_json::Value;

/// The tables whose CRUD routes this server does not serve yet, by table
/// name, sorted.
pub const NOT_SERVED_TABLES: &[&str] = &[
    "AIAgentTaskPullRequest",
    "AIConversation",
    "AIConversationMessage",
    "AIRun",
    "AIRunEvent",
    "Alert",
    "AlertEpisode",
    "AlertEpisodeFeed",
    "AlertEpisodeInternalNote",
    "AlertEpisodeMember",
    "AlertEpisodeOwnerTeam",
    "AlertEpisodeOwnerUser",
    "AlertEpisodeStateTimeline",
    "AlertFeed",
    "AlertInternalNote",
    "AlertMeasurementValue",
    "AlertOwnerTeam",
    "AlertOwnerUser",
    "AlertStateTimeline",
    "AlertVideoCall",
    "ApiKey",
    "AutoRemediationDecision",
    "AutoRemediationSuggestion",
    "BackupSetting",
    "CallLog",
    "DataAlert",
    "EmailLog",
    "File",
    "GlobalConfig",
    "Incident",
    "IncidentAlert",
    "IncidentEpisode",
    "IncidentEpisodeFeed",
    "IncidentEpisodeInternalNote",
    "IncidentEpisodeMember",
    "IncidentEpisodeOwnerTeam",
    "IncidentEpisodeOwnerUser",
    "IncidentEpisodePublicNote",
    "IncidentEpisodeRoleMember",
    "IncidentEpisodeStateTimeline",
    "IncidentFeed",
    "IncidentInternalNote",
    "IncidentMeasurementValue",
    "IncidentMember",
    "IncidentOwnerTeam",
    "IncidentOwnerUser",
    "IncidentPostmortemActionItem",
    "IncidentPostmortemComment",
    "IncidentPostmortemVersion",
    "IncidentPublicNote",
    "IncidentSla",
    "IncidentStateTimeline",
    "IncidentVideoCall",
    "LlmLog",
    "MetricType",
    "MonitorProbe",
    "OnCallDutyPolicyExecutionLog",
    "OnCallDutyPolicyExecutionLogTimeline",
    "Project",
    "PushNotificationLog",
    "RunbookExecution",
    "RunnerJob",
    "SecurityBlocklistFeed",
    "SmsLog",
    "TableView",
    "TelegramLog",
    "TelemetryException",
    "TelemetryExceptionActivity",
    "TelemetrySourceMap",
    "UserTotpAuth",
    "VercelMarketplaceInstallation",
    "WebhookLog",
    "WhatsAppLog",
    "Workflow",
    "WorkflowVariable",
    "WorkspaceNotificationLog",
    "WorkspaceProjectAuthToken",
    "WorkspaceUserAuthToken",
];

/// What the routes of a table this server does not serve yet answer, naming
/// the table as its model does (`singular_name`).
pub fn not_served_message(singular_name: &str) -> String {
    format!("{singular_name} is not served by this OneUptime server yet.")
}

/// One table's CRUD routes: their path under the API's prefix, lowercase, and
/// what they answer.
#[derive(Debug)]
struct NotServed {
    path: String,
    message: String,
}

/// `router`, `BaseApiRouter`'s under `prefix`, with the CRUD routes of
/// `tables` refused: each table's path and every path under it. A name that
/// is no PostgreSQL table, or a table without CRUD routes, refuses nothing.
pub fn refuse(router: Router, prefix: &str, tables: &[&str]) -> Router {
    let refused: Vec<NotServed> = tables
        .iter()
        .filter_map(|table| find_pg_table(table))
        .filter_map(|table| {
            table.crud_api_path.map(|path| NotServed {
                path: format!("{prefix}{path}").to_ascii_lowercase(),
                message: not_served_message(table.singular_name),
            })
        })
        .collect();
    router.layer(from_fn_with_state(Arc::new(refused), refuse_not_served))
}

/// Answers a request for a route of a table this server does not serve yet,
/// and hands any other request on.
async fn refuse_not_served(
    State(refused): State<Arc<Vec<NotServed>>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_ascii_lowercase();
    let Some(table) = refused.iter().find(|table| {
        path.strip_prefix(table.path.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }) else {
        return next.run(request).await;
    };
    let error = build_error_response(
        ExceptionCode::BadDataException,
        &table.message,
        ErrorField::Message,
        None,
        None,
        None,
    );
    (
        StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_REQUEST),
        Json(Value::Object(error.body)),
    )
        .into_response()
}
