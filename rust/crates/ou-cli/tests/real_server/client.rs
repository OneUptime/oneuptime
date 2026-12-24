//! The CLI's API client (`ou_cli::client::ApiClient`) and its lookup of people by address,
//! against the real server: the request each call sends, and what it makes of the answer.

use crate::support::*;
use ou_cli::client::{AdminDoctorHealthResponse, ApiClient};
use ou_cli::resources::find_person_id_by_email;
use ou_cli::CliExitCode;
use serde_json::{json, Value};

/// An API key no project has.
const UNKNOWN_KEY: &str = "5e000000-0000-4000-8000-0000000000ff";

/// The method, path, key and body of each request the server was sent, in order.
fn requests(server: &RealServer) -> Vec<(String, String, Option<String>, Value)> {
    server
        .sent()
        .into_iter()
        .map(|sent| (sent.method, sent.path, sent.api_key, sent.body))
        .collect()
}

/// A call without a record's ID goes to the collection's path, with the body it is given and
/// no empty `miscDataProps`; an empty key sends no `APIKey` header. OneUptime refuses each of
/// these: none is a request it serves.
#[tokio::test(flavor = "multi_thread")]
async fn calls_without_an_id_go_to_the_collection_path() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let client = ApiClient::new(&server.url, API_KEY)?;
    let key = Some(API_KEY.to_string());

    let read = client.read("/incident", "", json!({ "title": true })).await;
    assert!(read.is_err(), "{read:?}");
    let update = client
        .update("/incident", "", json!({ "title": "New" }))
        .await;
    assert!(update.is_err(), "{update:?}");
    let delete = client.delete("/incident", "", Some(json!({}))).await;
    assert!(delete.is_err(), "{delete:?}");
    let create = client
        .create("/incident", json!({ "title": "T" }), Some(json!({})))
        .await
        .err()
        .ok_or("OneUptime needs an incident's severity")?;
    assert_eq!(
        create.message,
        "API error (400): incidentSeverityId is required. Fill in Incident Severity ID, then try again."
    );
    let keyless = ApiClient::new(&server.url, "")?
        .count("/incident", json!({}))
        .await
        .err()
        .ok_or("OneUptime counts nothing for a caller without a key")?;
    assert_eq!(keyless.exit_code(), CliExitCode::AuthError, "{keyless:?}");

    assert_eq!(
        requests(&server),
        [
            (
                "POST".to_string(),
                "/api/incident".to_string(),
                key.clone(),
                json!({ "select": { "title": true } })
            ),
            (
                "PUT".to_string(),
                "/api/incident".to_string(),
                key.clone(),
                json!({ "data": { "title": "New" } })
            ),
            (
                "DELETE".to_string(),
                "/api/incident".to_string(),
                key.clone(),
                Value::Null
            ),
            (
                "POST".to_string(),
                "/api/incident".to_string(),
                key,
                json!({ "data": { "title": "T" } })
            ),
            (
                "POST".to_string(),
                "/api/incident/count".to_string(),
                None,
                json!({ "query": {}, "select": {}, "skip": 0, "limit": 10, "sort": {} })
            ),
        ]
    );
    Ok(())
}

/// Each of the client's calls, as OneUptime answers it.
#[tokio::test(flavor = "multi_thread")]
async fn the_api_client_speaks_each_route_of_the_real_server() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let responders = "6b0e4a5c-1d2e-4f3a-8b9c-0d1e2f3a4b5c";
    let owners = "7c1f5b6d-2e3f-4a4b-9cad-1e2f3a4b5c6d";
    server
        .run_sql(&format!(
            r#"INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug") VALUES
                 ('{responders}', 1, '{PROJECT_ID}', 'Responders', 'responders'),
                 ('{owners}', 1, '{PROJECT_ID}', 'Owners', 'owners')"#
        ))
        .await?;
    let client = ApiClient::new(&server.url, API_KEY)?;
    assert_eq!(client.base_url(), server.url);
    assert_eq!(
        client.get_server_version().await?.as_deref(),
        Some(SERVER_VERSION)
    );
    let project = client
        .read_key_project()
        .await?
        .ok_or("the key reads its project")?;
    assert_eq!(project["name"], json!("Acme"));
    let unknown = ApiClient::new(&server.url, UNKNOWN_KEY)?;
    let refused = unknown
        .read_key_project()
        .await
        .err()
        .ok_or("OneUptime does not take the key")?;
    assert_eq!(refused.message, "API error (400): Invalid API Key");

    // A create with what only OneUptime writes, and props besides the record.
    let created = client
        .create(
            "/incident",
            json!({ "title": "Test", "incidentSeverityId": INCIDENT_HIGH, "slug": "mine" }),
            Some(json!({ "email": "a@b.com" })),
        )
        .await?;
    assert_eq!(created.fields_left_out.as_deref(), Some("slug"));
    assert_eq!(created.body["title"], json!("Test"));
    assert_eq!(
        server
            .bodies("POST", "/api/incident")
            .last()
            .map(|body| &body["miscDataProps"]),
        Some(&json!({ "email": "a@b.com" }))
    );

    let got = client
        .read("/incident", INCIDENT_1, json!({ "title": true }))
        .await?;
    assert_eq!(got.body["title"], json!("Checkout is down"));
    let listed = client
        .list(
            "/incident",
            json!({}),
            json!({ "_id": true }),
            0,
            10,
            json!({}),
        )
        .await?;
    assert_eq!(listed.body["data"].as_array().map(Vec::len), Some(4));
    let counted = client.count("/incident", json!({})).await?;
    assert_eq!(counted.body["count"], json!(4));
    let grouped = client
        .count_by_group("/incident", json!({}), json!(["currentIncidentStateId"]))
        .await?;
    assert_eq!(grouped.body["hasMore"], json!(false));
    client
        .update("/incident", INCIDENT_1, json!({ "title": "New" }))
        .await?;
    assert_eq!(
        server
            .texts(
                r#"SELECT "title" FROM "Incident" WHERE "_id" = $1::uuid"#,
                INCIDENT_1
            )
            .await?,
        ["New"]
    );

    // A delete sends its props only when it has some.
    server.forget_sent();
    client.delete("/custom-role", responders, None).await?;
    client
        .delete(
            "/custom-role",
            owners,
            Some(json!({ "workflowsRunAs": "Default" })),
        )
        .await?;
    assert_eq!(
        requests(&server),
        [
            (
                "DELETE".to_string(),
                format!("/api/custom-role/{responders}/"),
                Some(API_KEY.to_string()),
                Value::Null
            ),
            (
                "DELETE".to_string(),
                format!("/api/custom-role/{owners}/"),
                Some(API_KEY.to_string()),
                json!({ "miscDataProps": { "workflowsRunAs": "Default" } })
            ),
        ]
    );

    // The server's health: the master admin's to read; a project's key, or a key OneUptime
    // does not take, is turned away and the check skipped.
    let master = ApiClient::new(&server.url, MASTER_API_KEY)?;
    assert!(matches!(
        master.get_admin_doctor_health().await?,
        AdminDoctorHealthResponse::Ok(_)
    ));
    assert!(matches!(
        client.get_admin_doctor_health().await?,
        AdminDoctorHealthResponse::Skipped(422)
    ));
    assert!(matches!(
        unknown.get_admin_doctor_health().await?,
        AdminDoctorHealthResponse::Skipped(_)
    ));

    // An upload to the telemetry ingest, with the project's ingestion key and with one
    // OneUptime does not take.
    let keyless = ApiClient::new(&server.url, "")?;
    let symbols = json!({ "symbolFiles": [{
        "debugId": crate::telemetry::APP_DEBUG_ID,
        "architecture": "arm64",
        "binaryName": "MyApp",
        // What `dsym upload` sends of the app's binary.
        "symbols": "oneuptime-apple-symbols 1\n4100\n4000 main\n20 helper\n20 $s5MyApp4mainyyF",
    }] });
    let stored = keyless
        .post_ingest(INGESTION_KEY, "/dsyms/v1/upload", symbols.clone())
        .await?;
    assert_eq!(
        stored.body["dsyms"][0]["debugId"],
        json!(crate::telemetry::APP_DEBUG_ID)
    );
    let wrong_key = keyless
        .post_ingest(
            "6e000000-0000-4000-8000-0000000000ff",
            "/dsyms/v1/upload",
            symbols,
        )
        .await
        .err()
        .ok_or("a wrong ingestion key must be refused")?;
    assert_eq!(wrong_key.status_code, Some(401));
    assert!(
        wrong_key
            .message
            .starts_with("API error (401): Invalid ingestion token."),
        "{wrong_key:?}"
    );
    assert_eq!(wrong_key.exit_code(), CliExitCode::AuthError);
    let tokens: Vec<Option<String>> = server
        .sent()
        .into_iter()
        .filter(|sent| sent.path == "/dsyms/v1/upload")
        .map(|sent| sent.token)
        .collect();
    assert_eq!(
        tokens,
        [
            Some(INGESTION_KEY.to_string()),
            Some("6e000000-0000-4000-8000-0000000000ff".to_string())
        ]
    );
    Ok(())
}

/// `findPersonIdByEmail` asks for the address as OneUptime keeps it, oldest membership first,
/// and finds a person, or nobody.
#[tokio::test(flavor = "multi_thread")]
async fn person_lookup_asks_the_server_for_that_address_oldest_first() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let client = ApiClient::new(&server.url, API_KEY)?;
    assert_eq!(
        find_person_id_by_email(&client, "  Ada@Example.com ").await?,
        Some(ADA_ID.to_string())
    );
    assert_eq!(
        server.bodies("POST", "/api/team-member/get-list"),
        [json!({
            "query": { "user": { "email": "ada@example.com" } },
            "select": { "_id": true, "userId": true, "user": { "_id": true, "email": true } },
            "skip": 0,
            "limit": 100,
            "sort": { "createdAt": "ASC" }
        })]
    );
    assert_eq!(
        find_person_id_by_email(&client, "nobody@example.com").await?,
        None
    );
    Ok(())
}
