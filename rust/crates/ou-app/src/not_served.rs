//! The routes this server does not serve yet. Until it serves a table as
//! Node does, the table's routes answer as Node answers a request it
//! refuses: 400, saying the table is not served by this OneUptime server
//! yet. [`NOT_SERVED`] names each such table, whole or by the operations of
//! its CRUD routes; a table leaves it, or an operation its entry, when this
//! server serves it.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_schema_ir::find_pg_table;
use ou_wire::error::{build_error_response, ErrorField, ExceptionCode};
use serde_json::Value;

/// What a route of `ou_base_api::BaseApiRouter` does with a table's
/// records, read from its method and its path under the table's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    /// `POST <path>`.
    Create,
    /// `<path>/get-list`.
    List,
    /// `<path>/count` and `<path>/count-by-group`.
    Count,
    /// `<path>/:id/get-item` and `<path>/:id/markdown-files`.
    Get,
    /// `PUT <path>/:id`, `<path>/:id/update-item` and `<path>/:id/move`.
    Update,
    /// `DELETE <path>/:id` and `<path>/:id/delete-item`.
    Delete,
}

/// Every operation: a table none of whose routes is served yet.
pub const EVERY_OPERATION: &[Operation] = &[
    Operation::Create,
    Operation::List,
    Operation::Count,
    Operation::Get,
    Operation::Update,
    Operation::Delete,
];

/// A table this server does not serve yet, whole or in part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotServedTable {
    /// The table, by its model's table name.
    pub table: &'static str,
    /// The operations whose routes answer that the table is not served yet.
    /// While any does, so does every other route under the table's path:
    /// `BaseApiRouter`'s `record-ownership`, and other routers' routes.
    pub operations: &'static [Operation],
}

impl NotServedTable {
    /// `table`, none of whose routes is served yet.
    pub const fn whole(table: &'static str) -> Self {
        Self {
            table,
            operations: EVERY_OPERATION,
        }
    }

    /// `table`, served but for the routes of `operations`.
    pub const fn only(table: &'static str, operations: &'static [Operation]) -> Self {
        Self { table, operations }
    }
}

/// The tables this server does not serve yet, whole or in part, sorted by
/// table name.
pub const NOT_SERVED: &[NotServedTable] = &[
    NotServedTable::whole("AIAgentTaskPullRequest"),
    NotServedTable::only("AIConversation", &[Operation::Count]),
    NotServedTable::only("AIConversationMessage", &[Operation::Count]),
    NotServedTable::whole("AIRun"),
    NotServedTable::only("AIRunEvent", &[Operation::Count]),
    NotServedTable::whole("Alert"),
    NotServedTable::whole("AlertEpisode"),
    NotServedTable::whole("AlertEpisodeFeed"),
    NotServedTable::whole("AlertEpisodeInternalNote"),
    NotServedTable::whole("AlertEpisodeMember"),
    NotServedTable::whole("AlertEpisodeOwnerTeam"),
    NotServedTable::whole("AlertEpisodeOwnerUser"),
    NotServedTable::whole("AlertEpisodeStateTimeline"),
    NotServedTable::whole("AlertFeed"),
    NotServedTable::whole("AlertInternalNote"),
    NotServedTable::whole("AlertMeasurementValue"),
    NotServedTable::whole("AlertOwnerTeam"),
    NotServedTable::whole("AlertOwnerUser"),
    NotServedTable::whole("AlertStateTimeline"),
    NotServedTable::whole("AlertVideoCall"),
    NotServedTable::whole("ApiKey"),
    NotServedTable::whole("AutoRemediationDecision"),
    NotServedTable::whole("AutoRemediationSuggestion"),
    NotServedTable::whole("BackupSetting"),
    NotServedTable::whole("CallLog"),
    NotServedTable::whole("DataAlert"),
    NotServedTable::whole("EmailLog"),
    NotServedTable::only("File", &[Operation::Create]),
    NotServedTable::whole("GlobalConfig"),
    // Until its create, update and delete run Node's GlobalSsoService checks.
    NotServedTable::only(
        "GlobalSSO",
        &[Operation::Create, Operation::Update, Operation::Delete],
    ),
    NotServedTable::whole("Incident"),
    NotServedTable::whole("IncidentAlert"),
    NotServedTable::whole("IncidentEpisode"),
    NotServedTable::whole("IncidentEpisodeFeed"),
    NotServedTable::whole("IncidentEpisodeInternalNote"),
    NotServedTable::whole("IncidentEpisodeMember"),
    NotServedTable::whole("IncidentEpisodeOwnerTeam"),
    NotServedTable::whole("IncidentEpisodeOwnerUser"),
    NotServedTable::whole("IncidentEpisodePublicNote"),
    NotServedTable::whole("IncidentEpisodeRoleMember"),
    NotServedTable::whole("IncidentEpisodeStateTimeline"),
    NotServedTable::whole("IncidentFeed"),
    NotServedTable::whole("IncidentInternalNote"),
    NotServedTable::whole("IncidentMeasurementValue"),
    NotServedTable::whole("IncidentMember"),
    NotServedTable::whole("IncidentOwnerTeam"),
    NotServedTable::whole("IncidentOwnerUser"),
    NotServedTable::whole("IncidentPostmortemActionItem"),
    NotServedTable::whole("IncidentPostmortemComment"),
    NotServedTable::whole("IncidentPostmortemVersion"),
    NotServedTable::whole("IncidentPublicNote"),
    NotServedTable::whole("IncidentSla"),
    NotServedTable::whole("IncidentStateTimeline"),
    NotServedTable::whole("IncidentVideoCall"),
    NotServedTable::whole("LlmLog"),
    NotServedTable::whole("MetricType"),
    NotServedTable::whole("MonitorProbe"),
    NotServedTable::whole("OnCallDutyPolicyExecutionLog"),
    NotServedTable::whole("OnCallDutyPolicyExecutionLogTimeline"),
    NotServedTable::only(
        "Project",
        &[Operation::Create, Operation::Update, Operation::Delete],
    ),
    NotServedTable::whole("PushNotificationLog"),
    NotServedTable::whole("RunbookExecution"),
    // Until its create and update run Node's RunnerService checks.
    NotServedTable::only("Runner", &[Operation::Create, Operation::Update]),
    NotServedTable::whole("RunnerJob"),
    NotServedTable::whole("SecurityBlocklistFeed"),
    NotServedTable::whole("SmsLog"),
    NotServedTable::whole("TableView"),
    NotServedTable::whole("TelegramLog"),
    NotServedTable::whole("TelemetryException"),
    NotServedTable::whole("TelemetryExceptionActivity"),
    NotServedTable::whole("TelemetrySourceMap"),
    // Until its create, update and delete run Node's UserService checks.
    NotServedTable::only(
        "User",
        &[Operation::Create, Operation::Update, Operation::Delete],
    ),
    // Until its update and delete run Node's UserSessionService checks.
    NotServedTable::only("UserSession", &[Operation::Update, Operation::Delete]),
    NotServedTable::whole("UserTotpAuth"),
    NotServedTable::whole("VercelMarketplaceInstallation"),
    NotServedTable::whole("WebhookLog"),
    NotServedTable::whole("WhatsAppLog"),
    NotServedTable::whole("Workflow"),
    NotServedTable::whole("WorkflowVariable"),
    NotServedTable::whole("WorkspaceNotificationLog"),
    NotServedTable::whole("WorkspaceProjectAuthToken"),
    NotServedTable::only("WorkspaceUserAuthToken", &[Operation::Count]),
];

/// What the routes of a table this server does not serve yet answer, naming
/// the table as its model does (`singular_name`).
pub fn not_served_message(singular_name: &str) -> String {
    format!("{singular_name} is not served by this OneUptime server yet.")
}

/// Which routes a refusal reads the operation of.
#[derive(Clone, Copy, Debug)]
enum Routes {
    /// `BaseApiRouter`'s: each route's operation is read from its method
    /// and path ([`operation`]).
    Crud,
    /// Another router's: none is a CRUD route, so each under a table's path
    /// is refused while any operation of the table is.
    Other,
}

/// One table's routes: their path under the API's prefix, lowercase, what
/// they answer, and the operations refused.
#[derive(Debug)]
struct NotServed {
    path: String,
    message: String,
    operations: &'static [Operation],
}

/// The tables a router's routes are refused for, and which routes they are.
#[derive(Debug)]
struct Refusal {
    tables: Vec<NotServed>,
    routes: Routes,
}

/// `router`, `BaseApiRouter`'s under `prefix`, with the routes of the
/// operations `tables` name refused, and, while any operation of a table
/// is, its other routes under the table's path (`record-ownership`). A name
/// that is no PostgreSQL table, or a table without CRUD routes, refuses
/// nothing.
pub fn refuse(router: Router, prefix: &str, tables: &[NotServedTable]) -> Router {
    refusing(router, prefix, tables, Routes::Crud)
}

/// `router`, another router's, its paths under the API's `prefix` as
/// `BaseApiRouter`'s are: its routes under the path of a table in `tables`
/// answer that the table is not served while any operation of the table is
/// not.
pub fn refuse_under(router: Router, prefix: &str, tables: &[NotServedTable]) -> Router {
    refusing(router, prefix, tables, Routes::Other)
}

/// `router`, with the routes of `tables` refused as `routes` reads them.
fn refusing(router: Router, prefix: &str, tables: &[NotServedTable], routes: Routes) -> Router {
    let tables = tables
        .iter()
        .filter_map(|entry| Some((entry.operations, find_pg_table(entry.table)?)))
        .filter_map(|(operations, table)| {
            table.crud_api_path.map(|path| NotServed {
                path: format!("{prefix}{path}").to_ascii_lowercase(),
                message: not_served_message(table.singular_name),
                operations,
            })
        })
        .collect();
    let refusal = Refusal { tables, routes };
    router.layer(from_fn_with_state(Arc::new(refusal), refuse_not_served))
}

/// The operation of `BaseApiRouter`'s route for `method` at `rest`, its path
/// under the table's: none for `record-ownership`, which reads whose the
/// records are, or for a request no route of the table answers.
fn operation(method: &Method, rest: &str) -> Option<Operation> {
    let segments: Vec<&str> = rest.split('/').skip(1).collect();
    let operation = match (method.as_str(), segments.as_slice()) {
        ("POST", []) => Operation::Create,
        ("GET" | "POST", ["get-list"]) => Operation::List,
        ("POST", ["count" | "count-by-group"]) => Operation::Count,
        ("GET" | "POST", [_, "get-item" | "markdown-files"]) => Operation::Get,
        ("PUT", [_]) | ("POST", [_, "update-item" | "move"]) => Operation::Update,
        ("DELETE", [_]) | ("POST", [_, "delete-item"]) => Operation::Delete,
        _ => return None,
    };
    Some(operation)
}

/// Answers a request for a route of a table this server does not serve yet,
/// and hands any other request on.
async fn refuse_not_served(
    State(refusal): State<Arc<Refusal>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_ascii_lowercase();
    let refused = refusal.tables.iter().find_map(|table| {
        let rest = path
            .strip_prefix(table.path.as_str())
            .filter(|rest| rest.is_empty() || rest.starts_with('/'))?;
        let operation = match refusal.routes {
            Routes::Crud => operation(request.method(), rest),
            Routes::Other => None,
        };
        let refused = match operation {
            Some(operation) => table.operations.contains(&operation),
            None => !table.operations.is_empty(),
        };
        refused.then_some(table)
    });
    let Some(table) = refused else {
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
