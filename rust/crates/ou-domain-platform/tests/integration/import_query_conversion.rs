//! `DashboardAPI`'s `/import/convert-query-with-ai` on a server with
//! OneUptime AI: after Node's checks of the caller, the body the import's
//! preview sends is handed to the conversion as it was sent, for the
//! caller's project, and its answer or its refusal is the route's.
use std::sync::Arc;

use crate::common::{
    member_headers, outsider_headers, platform_parts, router, send_json, TestResult,
};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use ou_db_pg::DbError;
use ou_domain_platform::state::ImportQueryConverter;
use parking_lot::Mutex;
use serde_json::{json, Value};
use uuid::Uuid;

const ROUTE: &str = "/api/dashboard/import/convert-query-with-ai";

/// A conversion that answers as it is told, and keeps what it was asked.
#[derive(Debug, Default)]
struct RecordingConverter {
    refuse: Option<String>,
    asked: Mutex<Vec<(String, Option<String>, Value)>>,
}

#[async_trait]
impl ImportQueryConverter for RecordingConverter {
    async fn convert_query(
        &self,
        project_id: &str,
        user_id: Option<&str>,
        body: &Value,
    ) -> Result<Value, DbError> {
        self.asked.lock().push((
            project_id.to_string(),
            user_id.map(str::to_string),
            body.clone(),
        ));
        match &self.refuse {
            Some(message) => Err(DbError::BadData(message.clone())),
            None => Ok(json!({ "promQL": "avg(system_cpu_user)", "explanation": "CPU." })),
        }
    }
}

fn served_by(converter: Arc<RecordingConverter>) -> axum::Router {
    let (state, _store) = platform_parts();
    router(Arc::new(state.with_import_query_converter(converter)))
}

/// A member who may create dashboards gets the conversion's answer; the
/// conversion is asked with the preview's body, the project and the caller.
#[tokio::test]
async fn a_member_who_may_create_dashboards_gets_the_conversion() -> TestResult {
    let converter = Arc::new(RecordingConverter::default());
    let app = served_by(Arc::clone(&converter));
    let project = Uuid::new_v4().to_string();
    let user = Uuid::new_v4().to_string();
    let body = json!({
        "language": "Datadog",
        "query": "avg:system.cpu.user{*}",
        "variableNames": ["host"],
    });
    let reply = send_json(
        &app,
        Method::POST,
        ROUTE,
        &member_headers(&user, &project, "CreateDashboard"),
        &body,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({ "promQL": "avg(system_cpu_user)", "explanation": "CPU." })
    );
    assert_eq!(
        converter.asked.lock().clone(),
        vec![(project, Some(user), body)]
    );
    Ok(())
}

/// What the conversion refuses with is the route's answer, as Node's error
/// handler answers a thrown `BadDataException`.
#[tokio::test]
async fn the_conversions_refusal_is_the_routes() -> TestResult {
    let refusal = "Say which language the query is in: PromQL or Datadog.";
    let converter = Arc::new(RecordingConverter {
        refuse: Some(refusal.to_string()),
        ..RecordingConverter::default()
    });
    let app = served_by(Arc::clone(&converter));
    let project = Uuid::new_v4().to_string();
    let user = Uuid::new_v4().to_string();
    let reply = send_json(
        &app,
        Method::POST,
        ROUTE,
        &member_headers(&user, &project, "ProjectOwner"),
        &json!({ "query": "up" }),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.json()?, json!({ "error": refusal }));
    assert_eq!(converter.asked.lock().len(), 1);
    Ok(())
}

/// Node's checks come first: someone who is not a member, or a member who
/// may not create dashboards, is refused and nothing is converted.
#[tokio::test]
async fn a_caller_node_refuses_is_refused_before_any_conversion() -> TestResult {
    let converter = Arc::new(RecordingConverter::default());
    let app = served_by(Arc::clone(&converter));
    let project = Uuid::new_v4().to_string();
    let body = json!({ "language": "PromQL", "query": "up" });

    let viewer = Uuid::new_v4().to_string();
    let reply = send_json(
        &app,
        Method::POST,
        ROUTE,
        &member_headers(&viewer, &project, "Viewer"),
        &body,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        reply.json()?,
        json!({ "error": "Converting a query with OneUptime AI takes a role that can create dashboards." })
    );

    let outsider = Uuid::new_v4().to_string();
    let reply = send_json(
        &app,
        Method::POST,
        ROUTE,
        &outsider_headers(&outsider, &project),
        &body,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        reply.json()?,
        json!({ "error": "You are not authorized to access this project's data." })
    );

    let reply = send_json(&app, Method::POST, ROUTE, &[], &body).await?;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    assert!(converter.asked.lock().is_empty());
    Ok(())
}
