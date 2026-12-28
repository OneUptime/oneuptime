//! What a scrub rule being written would take away (`POST /api/telemetry/scrub-rule-readers`),
//! through the router over a PostgreSQL database of the test's own: the monitors and SLOs that
//! read what the rule would hide, named or counted as the person may read them, where Data
//! Security found the rule's data type, what Security Events would lose, and who may ask.
use crate::common;
use crate::common::{
    api_key_headers, member_headers, outsider_headers, send_json, user_headers, HttpResponse,
    TestResult,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const READERS: &str = "/api/telemetry/scrub-rule-readers";

const NOT_A_MEMBER: &str = "You are not authorized to access this project's data.";

/// The platform's router over `pool`.
fn platform_over(pool: &PgPool) -> (Router, Arc<TwinStore>) {
    let config = PlatformConfig::default();
    let store = TwinStore::over(pool.clone(), &config);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let state = PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_hooked_service(Arc::new(service));
    (common::router(Arc::new(state)), store)
}

async fn post(
    router: &Router,
    headers: &[(&str, &str)],
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let response: HttpResponse = send_json(router, Method::POST, READERS, headers, &body).await?;
    Ok((response.status, response.json()?))
}

fn thrown(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!({ "error": message }))
}

/// A Logs monitor of `project` with one step.
async fn seed_log_monitor(
    store: &TwinStore,
    project: &str,
    status: &str,
    name: &str,
    step: Value,
) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    let steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [
            { "_type": "MonitorStep", "value": { "id": Uuid::new_v4().to_string(), "logMonitor": step } }
        ] }
    });
    store
        .seed_row(
            "Monitor",
            json!({
                "_id": id, "projectId": project, "name": name, "monitorType": "Logs",
                "currentMonitorStatusId": status, "monitorSteps": steps,
            }),
        )
        .await?;
    Ok(id)
}

/// A project with an operational status, as a monitor needs one.
async fn seed_status(store: &TwinStore, project: &str) -> TestResult<String> {
    let status = Uuid::new_v4().to_string();
    store
        .seed_row(
            "MonitorStatus",
            json!({
                "_id": status, "projectId": project, "name": "Operational", "color": "#2ecc71",
                "priority": 1, "isOperationalState": true, "isOfflineState": false,
            }),
        )
        .await?;
    Ok(status)
}

#[tokio::test]
async fn the_monitors_and_slos_that_read_what_a_rule_hides_are_named_or_counted() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool);
    let project = Uuid::new_v4().to_string();
    let status = seed_status(&store, &project).await?;
    let signups = seed_log_monitor(
        &store,
        &project,
        &status,
        "Signups by email",
        json!({ "severityTexts": ["Info"], "groupByAttributes": ["user.email"] }),
    )
    .await?;
    seed_log_monitor(
        &store,
        &project,
        &status,
        "Payments in prod",
        json!({ "attributes": { "env": "prod" }, "body": "payment" }),
    )
    .await?;
    let checkout = Uuid::new_v4().to_string();
    store
        .seed_row(
            "Service",
            json!({ "_id": checkout, "projectId": project, "name": "checkout" }),
        )
        .await?;
    let slo = Uuid::new_v4().to_string();
    store
        .seed_row(
            "ServiceLevelObjective",
            json!({
                "_id": slo, "projectId": project, "name": "Checkout succeeds",
                "sliType": "Request Success", "targetPercentage": 99.9,
                "requestFilter": "@http.route:/checkout*",
            }),
        )
        .await?;
    store
        .seed_row(
            "ServiceLevelObjectiveService",
            json!({ "serviceLevelObjectiveId": slo, "serviceId": checkout }),
        )
        .await?;
    let owner = user_headers("scrub-readers-owner", &project);

    // An email rule of logs: the monitor grouped by an attribute named for email addresses reads
    // what it leaves; the one filtering on env and searching the body for "payment" does not.
    let (code, answer) = post(
        &router,
        &owner,
        json!({ "signal": "log", "patternType": "email", "scrubAction": "redact" }),
    )
    .await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(
        answer,
        json!({
            "kinds": {
                "Monitor": {
                    "readers": [{
                        "id": signups, "name": "Signups by email",
                        "reads": [{ "part": "attributes", "key": "user.email", "use": "groupBy" }],
                    }],
                    "hiddenCount": 0,
                    "isChecked": true,
                },
                "Dashboard": { "readers": [], "hiddenCount": 0, "isChecked": true },
                "SavedView": { "readers": [], "hiddenCount": 0, "isChecked": true },
                "RecordingRule": { "readers": [], "hiddenCount": 0, "isChecked": true },
                "ServiceLevelObjective": { "readers": [], "hiddenCount": 0, "isChecked": true },
            },
            "securityEvents": { "isChecked": true, "sources": [], "loses": [] },
        })
    );

    // A trace rule hiding the route attribute whole: the SLO counting requests by it is named.
    let (_, answer) = post(
        &router,
        &owner,
        json!({ "signal": "trace", "patternType": "namedKeys", "attributeKeys": ["http.route"] }),
    )
    .await?;
    assert_eq!(
        answer["kinds"]["ServiceLevelObjective"],
        json!({
            "readers": [{
                "id": slo, "name": "Checkout succeeds",
                "reads": [{ "part": "attributes", "key": "http.route", "use": "search" }],
            }],
            "hiddenCount": 0,
            "isChecked": true,
        })
    );
    assert_eq!(answer["kinds"]["Monitor"]["readers"], json!([]));
    // A rule of another service leaves the SLO of the checkout service alone.
    let (_, answer) = post(
        &router,
        &owner,
        json!({
            "signal": "trace", "patternType": "namedKeys", "attributeKeys": ["http.route"],
            "serviceId": Uuid::new_v4().to_string(),
        }),
    )
    .await?;
    assert_eq!(
        answer["kinds"]["ServiceLevelObjective"]["readers"],
        json!([])
    );

    // Someone who may write log scrub rules but not read monitors or SLOs sees how many.
    let writer = member_headers(
        "scrub-readers-writer",
        &project,
        "CreateProjectLogScrubRule",
    );
    let (code, answer) = post(
        &router,
        &writer,
        json!({ "signal": "log", "patternType": "email" }),
    )
    .await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["kinds"]["Monitor"],
        json!({ "readers": [], "hiddenCount": 1, "isChecked": true })
    );
    Ok(())
}

#[tokio::test]
async fn where_data_security_found_a_type_and_what_security_events_loses() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool);
    let project = Uuid::new_v4().to_string();
    let status = seed_status(&store, &project).await?;
    let by_actor = seed_log_monitor(
        &store,
        &project,
        &status,
        "Logins by actor",
        json!({ "groupByAttributes": ["actor"] }),
    )
    .await?;
    let owner = user_headers("scrub-readers-evidence", &project);
    let email_rule = json!({ "signal": "log", "patternType": "email" });

    // Nothing says `actor` holds email addresses: the monitor keeps what it reads.
    let (_, answer) = post(&router, &owner, email_rule.clone()).await?;
    assert_eq!(answer["kinds"]["Monitor"]["readers"], json!([]));

    // Data Security found addresses under it in the project's logs; a finding it suppressed, or
    // one in another kind of store, says nothing.
    let logs = Uuid::new_v4().to_string();
    let traces = Uuid::new_v4().to_string();
    for (id, kind) in [(&logs, "Logs"), (&traces, "Traces")] {
        store
            .seed_row(
                "DataStore",
                json!({
                    "_id": id, "projectId": project, "name": kind, "kind": kind,
                    "storeKey": format!("telemetry:{kind}"),
                }),
            )
            .await?;
    }
    for (store_id, location, suppressed) in [
        (&traces, "attributes.actor", false),
        (&logs, "attributes.reviewer", true),
    ] {
        store
            .seed_row(
                "DataStoreFinding",
                json!({
                    "projectId": project, "dataStoreId": store_id, "dataTypeId": "email-address",
                    "findingKey": Uuid::new_v4().to_string(), "location": location,
                    "isSuppressed": suppressed,
                }),
            )
            .await?;
    }
    let (_, answer) = post(&router, &owner, email_rule.clone()).await?;
    assert_eq!(answer["kinds"]["Monitor"]["readers"], json!([]));
    store
        .seed_row(
            "DataStoreFinding",
            json!({
                "projectId": project, "dataStoreId": logs, "dataTypeId": "email-address",
                "findingKey": Uuid::new_v4().to_string(), "location": "attributes.Actor",
            }),
        )
        .await?;
    let (_, answer) = post(&router, &owner, email_rule.clone()).await?;
    assert_eq!(
        answer["kinds"]["Monitor"]["readers"],
        json!([{
            "id": by_actor, "name": "Logins by actor",
            "reads": [{ "part": "attributes", "key": "actor", "use": "groupBy" }],
        }])
    );

    // With "Your logs" on, an email rule takes who signed in; an IP Address rule the address, but
    // not when it hashes it.
    store
        .seed_row(
            "SecurityLogSource",
            json!({ "projectId": project, "isEnabled": true }),
        )
        .await?;
    let (_, answer) = post(&router, &owner, email_rule).await?;
    assert_eq!(
        answer["securityEvents"],
        json!({ "isChecked": true, "sources": ["logs"], "loses": ["userNames"] })
    );
    let (_, answer) = post(
        &router,
        &owner,
        json!({ "signal": "log", "patternType": "ipAddress" }),
    )
    .await?;
    assert_eq!(
        answer["securityEvents"]["loses"],
        json!(["clientAddresses"])
    );
    let (_, answer) = post(
        &router,
        &owner,
        json!({ "signal": "log", "patternType": "ipAddress", "scrubAction": "hash" }),
    )
    .await?;
    assert_eq!(answer["securityEvents"]["loses"], json!([]));
    Ok(())
}

#[tokio::test]
async fn who_may_ask_and_what_a_request_says() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, _store) = platform_over(&pool);
    let project = Uuid::new_v4().to_string();
    let rule = json!({ "signal": "log", "patternType": "email" });

    let viewer = member_headers("scrub-readers-viewer", &project, "ProjectMember");
    assert_eq!(
        post(&router, &viewer, rule.clone()).await?,
        thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to create or edit scrub rules, so OneUptime does not say what one would change."
        )
    );
    let stranger = outsider_headers("scrub-readers-stranger", &project);
    assert_eq!(
        post(&router, &stranger, rule.clone()).await?,
        thrown(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER)
    );
    let (status, _) = post(&router, &[], rule.clone()).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A person asks, not the project's key.
    let key = api_key_headers(&project);
    let (status, _) = post(&router, &key, rule).await?;
    assert!(status.is_client_error(), "{status}");

    let editor = member_headers(
        "scrub-readers-editor",
        &project,
        "EditProjectTraceScrubRule",
    );
    assert_eq!(
        post(&router, &editor, json!({ "signal": "trace", "patternType": "regex" })).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "Choose one of the pattern types: email, creditCard, ssn, phoneNumber, ipAddress, postalCode, coordinates, sensitiveKeys, namedKeys, custom."
        )
    );
    assert_eq!(
        post(
            &router,
            &editor,
            json!({ "signal": "trace", "patternType": "email", "serviceId": "checkout" })
        )
        .await?,
        thrown(
            StatusCode::BAD_REQUEST,
            r#""checkout" is not a service's id."#
        )
    );
    let (status, answer) = post(
        &router,
        &editor,
        json!({ "signal": "trace", "patternType": "custom", "customRegex": "ord-[0-9]+" }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["kinds"]["Dashboard"]["isChecked"], true);
    Ok(())
}

#[tokio::test]
async fn the_saved_views_and_recording_rules_that_read_what_a_rule_hides_are_named() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool);
    let project = Uuid::new_v4().to_string();
    let (alice_view, signups_rule, route_view) = (
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
    );
    store
        .seed_row(
            "LogSavedView",
            json!({
                "_id": alice_view, "projectId": project, "name": "Alice's lines",
                "query": { "attributes": { "actor": "alice@example.com" } },
            }),
        )
        .await?;
    store
        .seed_row(
            "LogRecordingRule",
            json!({
                "_id": signups_rule, "projectId": project, "name": "Signups per email",
                "outputMetricName": "signups_per_email",
                "definition": { "aggregationType": "Count", "groupByAttributes": ["user.email"] },
            }),
        )
        .await?;
    store
        .seed_row(
            "TraceSavedView",
            json!({
                "_id": route_view, "projectId": project, "name": "Checkout route",
                "query": { "filters": [["attributes.http.route", "/checkout"]] },
            }),
        )
        .await?;
    let owner = user_headers("scrub-views-owner", &project);

    // An email rule: the view filtering on an address it hides, and the rule grouping by one.
    let (code, answer) = post(
        &router,
        &owner,
        json!({ "signal": "log", "patternType": "email" }),
    )
    .await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["kinds"]["SavedView"]["readers"],
        json!([{
            "id": alice_view, "name": "Alice's lines", "list": "logs",
            "reads": [{ "part": "attributes", "key": "actor", "use": "filter" }],
        }])
    );
    assert_eq!(
        answer["kinds"]["RecordingRule"]["readers"],
        json!([{
            "id": signups_rule, "name": "Signups per email", "list": "logs",
            "reads": [{ "part": "attributes", "key": "user.email", "use": "groupBy" }],
        }])
    );
    // A trace rule hiding the route whole: the Traces view filtering on it.
    let (_, answer) = post(
        &router,
        &owner,
        json!({ "signal": "trace", "patternType": "namedKeys", "attributeKeys": ["http.route"] }),
    )
    .await?;
    assert_eq!(
        answer["kinds"]["SavedView"]["readers"],
        json!([{
            "id": route_view, "name": "Checkout route", "list": "traces",
            "reads": [{ "part": "attributes", "key": "http.route", "use": "filter" }],
        }])
    );
    assert_eq!(answer["kinds"]["RecordingRule"]["readers"], json!([]));
    Ok(())
}

#[tokio::test]
async fn the_dashboards_that_read_what_a_rule_hides_are_named_with_their_widgets() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool);
    let project = Uuid::new_v4().to_string();
    let (board, variables_board) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let stream = Uuid::new_v4().to_string();
    store
        .seed_row(
            "Dashboard",
            json!({
                "_id": board, "projectId": project, "name": "Sign-ins", "slug": "sign-ins",
                "dashboardViewConfig": { "components": [{
                    "componentType": "LogStream", "componentId": stream,
                    "arguments": { "title": "Alice", "attributeFilterQuery": "@actor:alice@example.com" },
                }] },
            }),
        )
        .await?;
    store
        .seed_row(
            "Dashboard",
            json!({
                "_id": variables_board, "projectId": project, "name": "By customer",
                "slug": "by-customer",
                "dashboardViewConfig": {
                    "components": [],
                    "variables": [{ "type": "Telemetry Attribute", "attributeKey": "customer_email" }],
                },
            }),
        )
        .await?;
    let owner = user_headers("scrub-dashboards-owner", &project);
    let (code, answer) = post(
        &router,
        &owner,
        json!({ "signal": "log", "patternType": "email" }),
    )
    .await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    // The board whose stream filters on an address the rule hides, with that widget; the board
    // whose variable lists an attribute named for email addresses, with no widget.
    assert_eq!(
        answer["kinds"]["Dashboard"],
        json!({
            "readers": [
                {
                    "id": variables_board, "name": "By customer",
                    "reads": [{ "part": "attributes", "key": "customer_email", "use": "filter" }],
                },
                {
                    "id": board, "name": "Sign-ins",
                    "widgets": [{ "id": stream, "title": "Alice", "type": "LogStream" }],
                    "reads": [{ "part": "attributes", "key": "actor", "use": "filter" }],
                },
            ],
            "hiddenCount": 0,
            "isChecked": true,
        })
    );
    Ok(())
}
