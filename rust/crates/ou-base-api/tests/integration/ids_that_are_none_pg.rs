//! What is no ID is refused with the name of the field it was given for, over a real PostgreSQL
//! (#17094; `OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use crate::api::{Api, TestResult};
use http::{Method, StatusCode};
use ou_db_pg::testing::{any_record, fresh_pool, store_record};
use ou_db_pg::SqlxPgExecutor;
use ou_schema_ir::find_pg_table;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
const SEVERITY: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);
const INCIDENT: Uuid = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6666);
const MONITOR: Uuid = Uuid::from_u128(0x7777_7777_7777_4777_8777_7777_7777_7777);

/// As Node's `UUIDColumnFilter` and `ObjectID.validateUUID` say it.
#[tokio::test]
async fn what_is_no_id_is_refused_with_the_name_of_its_field() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let api = Api::over(Arc::new(SqlxPgExecutor::new(pool, None)));
    let typed = json!({ "_type": "ObjectID", "value": "nope" });
    let any_of = |ids: Value| json!({ "_type": "Includes", "value": ids });

    let mut asked = Vec::new();
    for (filter, given) in [
        (
            json!({ "incidentSeverityId": "nope" }),
            r#""incidentSeverityId" in the query: "nope""#,
        ),
        (
            json!({ "incidentSeverityId": typed }),
            r#""incidentSeverityId" in the query: the ObjectID "nope""#,
        ),
        (
            json!({ "incidentSeverityId": any_of(json!([SEVERITY, "nope"])) }),
            r#""incidentSeverityId" in the query: "nope""#,
        ),
        (json!({ "_id": 1 }), r#""_id" in the query: the value 1"#),
        (
            json!({ "monitors": ["nope"] }),
            r#""monitors" in the query: "nope""#,
        ),
        (
            json!({ "monitors": any_of(json!([{ "_id": SEVERITY }, { "_id": "nope" }])) }),
            r#""monitors" in the query: "nope""#,
        ),
        (
            json!({ "owners": { "_type": "OwnedBy", "userIds": ["nope"] } }),
            r#""owners.userIds" in the query: "nope""#,
        ),
        (
            json!({ "linkedTo": { "_type": "LinkedTo", "relations": { "monitors": ["nope"] } } }),
            r#""linkedTo.monitors" in the query: "nope""#,
        ),
    ] {
        let body = json!({ "query": filter, "select": { "title": true } });
        for path in ["/incident/get-list", "/incident/count"] {
            asked.push((Method::POST, path.to_string(), body.clone(), given));
        }
    }
    let changed = json!({ "data": { "title": "Checkout is down", "incidentSeverityId": "nope" } });
    let of_data = r#""incidentSeverityId" in the data: "nope""#;
    asked.push((
        Method::POST,
        "/incident".to_string(),
        changed.clone(),
        of_data,
    ));
    asked.push((
        Method::PUT,
        format!("/incident/{INCIDENT}"),
        changed,
        of_data,
    ));
    for (method, path, body, given) in asked {
        assert_eq!(
            api.ask(method, &path, &body.to_string()).await?,
            (
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("Invalid ID for {given}. An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\".") })
            ),
            "{path} {body}"
        );
    }

    // Nor is another typed value one, whatever it holds.
    let name = json!({ "_type": "Name", "value": SEVERITY });
    let refused = format!(
        r#"Invalid ID for "incidentSeverityId" in the data: the object {name}. An ID is a UUID, such as "550e8400-e29b-41d4-a716-446655440000", sent as text or as {{"_type": "ObjectID", "value": "550e8400-e29b-41d4-a716-446655440000"}}."#
    );
    let body = json!({ "data": { "title": "Checkout is down", "incidentSeverityId": name } });
    for (method, path) in [
        (Method::POST, "/incident".to_string()),
        (Method::PUT, format!("/incident/{INCIDENT}")),
    ] {
        assert_eq!(
            api.ask(method, &path, &body.to_string()).await?,
            (StatusCode::BAD_REQUEST, json!({ "error": refused })),
            "{path}"
        );
    }

    let format = "Invalid ID format: \"nope\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").";
    for (method, path) in [
        (Method::POST, "/incident/nope/get-item"),
        (Method::PUT, "/incident/nope"),
        (Method::DELETE, "/incident/nope"),
    ] {
        assert_eq!(
            api.ask(
                method,
                path,
                r#"{ "data": { "title": "Checkout is down" } }"#
            )
            .await?,
            (StatusCode::BAD_REQUEST, json!({ "error": format })),
            "{path}"
        );
    }
    Ok(())
}

/// Node's `ObjectID.toDatabase` stores an empty ID as nothing.
#[tokio::test]
async fn an_empty_id_in_a_write_names_no_record() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let incidents = find_pg_table("Incident").ok_or("no Incident")?;
    let mut incident = any_record(incidents, INCIDENT, PROJECT, |column| !column.nullable);
    incident.insert("incidentSeverityId".to_string(), json!(SEVERITY));
    incident.insert("changeMonitorStatusToId".to_string(), json!(SEVERITY));
    let api = Api::over(Arc::new(SqlxPgExecutor::new(pool.clone(), None)));
    let path = format!("/incident/{INCIDENT}");
    for empty in [json!(""), json!({ "_type": "ObjectID", "value": "" })] {
        store_record(&pool, "Incident", &incident).await?;
        let body = json!({ "data": { "changeMonitorStatusToId": empty } }).to_string();
        let (status, answer) = api.ask(Method::PUT, &path, &body).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let stored: (Option<Uuid>, Uuid) = sqlx::query_as(
            r#"DELETE FROM "Incident" RETURNING "changeMonitorStatusToId", "incidentSeverityId""#,
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, (None, SEVERITY), "{empty}");

        // One that must be there is asked for.
        store_record(&pool, "Incident", &incident).await?;
        let body = json!({ "data": { "incidentSeverityId": empty } }).to_string();
        let answer = api.ask(Method::PUT, &path, &body).await?;
        let asked_for =
            "incidentSeverityId is required. Fill in Incident Severity ID, then try again.";
        assert_eq!(
            answer,
            (StatusCode::BAD_REQUEST, json!({ "error": asked_for }))
        );
        sqlx::query(r#"DELETE FROM "Incident""#)
            .execute(&pool)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn an_empty_id_is_no_records_and_a_related_record_may_be_named_whole() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let incidents = find_pg_table("Incident").ok_or("no Incident")?;
    let mut incident = any_record(incidents, INCIDENT, PROJECT, |column| !column.nullable);
    incident.insert("incidentSeverityId".to_string(), json!(SEVERITY));
    store_record(&pool, "Incident", &incident).await?;
    let api = Api::over(Arc::new(SqlxPgExecutor::new(pool, None)));
    for (filter, found) in [
        (json!({ "incidentSeverityId": SEVERITY }), 1),
        (json!({ "incidentSeverityId": "" }), 0),
        (json!({ "_id": "" }), 0),
        (json!({ "monitors": [{ "_id": SEVERITY }] }), 0),
    ] {
        let body = json!({ "query": filter }).to_string();
        let answer = api.ask(Method::POST, "/incident/count", &body).await?;
        assert_eq!(
            answer,
            (StatusCode::OK, json!({ "count": found })),
            "{body}"
        );
    }
    Ok(())
}

/// A body is a plain object and so is its `data`, whatever type either says it is: what they hold is
/// read as in every other body. An ID is its value, and one that is empty names no record.
#[tokio::test]
async fn a_body_that_says_it_is_a_typed_value_is_read_as_every_other() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    for (table, id) in [
        ("IncidentSeverity", SEVERITY),
        ("Incident", INCIDENT),
        ("Monitor", MONITOR),
    ] {
        let descriptor = find_pg_table(table).ok_or("no such table")?;
        let record = any_record(descriptor, id, PROJECT, |column| {
            !column.nullable && column.name != "isArchived"
        });
        store_record(&pool, table, &record).await?;
    }
    let api = Api::over(Arc::new(SqlxPgExecutor::new(pool.clone(), None)));
    let path = format!("/incident/{INCIDENT}");
    let of_two = |id: String| json!({ "_type": "ObjectID", "value": id, "_id": MONITOR });
    let (severity, empty) = (of_two(SEVERITY.to_string()), of_two(String::new()));
    for (body_is, data_is) in [
        (None, None),
        (Some("MonitorSteps"), None),
        (None, Some("Recurring")),
        (Some("DashboardViewConfig"), Some("MonitorSteps")),
    ] {
        let said = format!("{body_is:?} {data_is:?}");
        for (data, answered) in [
            (
                json!({ "title": said, "incidentSeverityId": severity }),
                StatusCode::OK,
            ),
            (json!({ "monitors": [empty] }), StatusCode::BAD_REQUEST),
            (
                json!({ "monitors": [{ "_id": empty }] }),
                StatusCode::BAD_REQUEST,
            ),
        ] {
            let mut body = json!({ "data": data });
            if let Some(body_is) = body_is {
                body["_type"] = json!(body_is);
            }
            if let Some(data_is) = data_is {
                body["data"]["_type"] = json!(data_is);
            }
            let (status, answer) = api.ask(Method::PUT, &path, &body.to_string()).await?;
            assert_eq!(status, answered, "{body} {answer}");
        }
        let stored: (String, Uuid, i64) = sqlx::query_as(
            r#"SELECT title, "incidentSeverityId", (SELECT COUNT(*) FROM "IncidentMonitor")
               FROM "Incident""#,
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, (said, SEVERITY, 0));
    }
    Ok(())
}
