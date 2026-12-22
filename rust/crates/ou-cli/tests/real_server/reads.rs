//! `list` and `get` against the real API (#14472, finding 11): the default select holds the
//! relations a key may read, as Node's `generateAllFieldsSelect` did, so a script reading an
//! incident's state or labels from `-o json` finds them, and dates come as Node's API wrote
//! them. What `-o json` prints is what the server sent, each key where the server wrote it
//! (#14645).

use crate::support::{
    pretty_json, raw_field, RealServer, TestResult, INCIDENT_1, INCIDENT_IDENTIFIED,
};
use ou_cli::CliExitCode;
use serde_json::Value;

#[tokio::test]
async fn get_and_list_hold_the_relations_a_key_may_read() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };

    let get = server
        .cli(&["incident", "get", INCIDENT_1, "-o", "json"])
        .await;
    assert_eq!(get.exit_code, CliExitCode::Success, "{get:?}");
    let incident: Value = serde_json::from_str(&get.stdout)?;
    assert_eq!(
        incident["currentIncidentState"]["_id"], INCIDENT_IDENTIFIED,
        "{incident}"
    );
    assert!(incident.get("labels").is_some(), "{incident}");
    // Dates as Node's API wrote them, which the docs show.
    assert_eq!(incident["createdAt"]["_type"], "DateTime", "{incident}");
    let read = server.answers("POST", &format!("/api/incident/{INCIDENT_1}/get-item"));
    assert_eq!(
        get.stdout,
        pretty_json(read.last().ok_or("the incident was read")?)
    );

    let list = server.cli(&["incident", "list", "-o", "json"]).await;
    assert_eq!(list.exit_code, CliExitCode::Success, "{list:?}");
    let listed = server.answers("POST", "/api/incident/get-list");
    assert_eq!(
        list.stdout,
        pretty_json(raw_field(
            listed.last().ok_or("the incidents were listed")?,
            "data"
        )?)
    );
    let incidents: Value = serde_json::from_str(&list.stdout)?;
    let first = incidents
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["_id"] == INCIDENT_1))
        .ok_or("INC-1 is listed")?;
    assert_eq!(first["currentIncidentState"]["_id"], INCIDENT_IDENTIFIED);
    Ok(())
}
