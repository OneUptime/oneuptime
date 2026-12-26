//! Alerts are linked to an incident from the Dashboard, several at a time, and one that is linked
//! already counts as done (#18108).

use crate::server::{allow, Server, TestResult};
use http::{Method, StatusCode};
use ou_db_pg::testing::{any_record, store_record};
use ou_schema_ir::find_pg_table;
use serde_json::json;
use std::path::Path;
use uuid::Uuid;

/// The Dashboard tells an alert that is linked already by the words of the refusal
/// (`isAlreadyLinkedError`): a constant it shares with the model.
#[tokio::test]
async fn an_alert_that_is_linked_already_is_answered_as_the_dashboard_reads_it() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let id = Uuid::new_v4();
    let project: Uuid = server.project.parse()?;
    for kind in ["Incident", "Alert"] {
        let table = find_pg_table(kind).ok_or("no such table")?;
        let mut record = any_record(table, id, project, |column| !column.nullable);
        record.insert("isPrivate".to_string(), json!(false));
        store_record(&server.pool, kind, &record).await?;
    }
    let link = json!({ "incidentId": id, "alertId": id });
    server
        .create(&owner, "/incident-alert", link.clone())
        .await?;
    let again = json!({ "data": link });
    let (status, answer) = server
        .ask(&owner, Method::POST, "/incident-alert", again)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");

    let shared = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../packages/Common/Types/Incident/IncidentAlertLink.ts");
    let shared = std::fs::read_to_string(shared)?;
    let words = shared
        .split_once("export const INCIDENT_ALERT_ALREADY_LINKED_MESSAGE")
        .and_then(|(_, words)| words.split('"').nth(1))
        .ok_or("no such constant")?;
    assert_eq!(answer["error"], words);
    Ok(())
}
