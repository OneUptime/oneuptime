//! The three routes: who may ask, whose connection it is, and what asking leaves behind.

use crate::common::{
    api_key_headers, member_headers, outsider_headers, platform_parts, router, send, send_json,
    HttpResponse,
};
use crate::support::{
    add_project, minutes_ago, okta, okta_event, server, text, Server, TestResult, OKTA_TOKEN,
    OKTA_URL,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_security_connectors::iso;
use ou_security_connectors::testing::{answer, FakeApi};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const NOT_ALLOWED: &str =
    "Project Owners, Project Admins, and Security Admins can run connection diagnostics.";
const NOT_THEIRS: &str = "You are not authorized to access this project's data.";

/// The server's routes, its products all `api`, as `headers` asks them.
struct Asking<'a> {
    router: Router,
    headers: Vec<(&'a str, &'a str)>,
}

fn serve(server: &Server, api: &Arc<FakeApi>) -> Router {
    let (state, _) = platform_parts();
    router(Arc::new(
        state.with_security_connections(server.connections(api)),
    ))
}

impl Asking<'_> {
    async fn post(&self, route: &str, body: &Value) -> TestResult<HttpResponse> {
        let uri = format!("/api/security-event-connection/{route}");
        send_json(&self.router, Method::POST, &uri, &self.headers, body).await
    }

    /// The error a refused request is answered with.
    async fn refusal(&self, route: &str, body: &Value) -> TestResult<(StatusCode, String)> {
        let response = self.post(route, body).await?;
        let error = text(&response.json()?, "error").to_string();
        Ok((response.status, error))
    }
}

fn bad_data(message: &str) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, message.to_string())
}

#[tokio::test]
async fn only_who_may_change_a_connection_runs_and_tests_it_and_only_their_projects_own(
) -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    let api = okta(Vec::new());
    let router = serve(&server, &api);
    let (user, project) = (Uuid::new_v4().to_string(), server.project.to_string());
    let other_project = add_project(&server.pool).await?.to_string();
    let routes = [
        (format!("{connection}/run"), json!({ "type": "test" })),
        ("test".to_string(), json!({ "connectionId": connection })),
        (
            "field-choices".to_string(),
            json!({ "connectionId": connection }),
        ),
    ];

    for (route, body) in &routes {
        let uri = format!("/api/security-event-connection/{route}");
        let anonymous = send(&router, Method::POST, &uri, &[], None).await?;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED, "{route}");
        let as_role = |permissions: &'static str| Asking {
            router: router.clone(),
            headers: member_headers(&user, &project, permissions),
        };
        for role in [
            "SecurityViewer",
            "SecurityMember",
            "ProjectMember",
            "Viewer",
        ] {
            let refused = as_role(role).refusal(route, body).await?;
            assert_eq!(
                refused,
                (StatusCode::UNPROCESSABLE_ENTITY, NOT_ALLOWED.to_string()),
                "{role} {route}"
            );
        }
        let stranger = Asking {
            router: router.clone(),
            headers: outsider_headers(&user, &other_project),
        };
        assert_eq!(
            stranger.refusal(route, body).await?.0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        // Who may, in another project: its id is answered as one that is nowhere.
        let elsewhere = Asking {
            router: router.clone(),
            headers: member_headers(&user, &other_project, "ProjectOwner"),
        };
        assert_eq!(
            elsewhere.refusal(route, body).await?,
            (StatusCode::UNPROCESSABLE_ENTITY, NOT_THEIRS.to_string()),
            "{route}"
        );
    }
    let nowhere = Asking {
        router: router.clone(),
        headers: member_headers(&user, &project, "SecurityAdmin"),
    };
    let missing = Uuid::new_v4();
    assert_eq!(
        nowhere
            .refusal(&format!("{missing}/run"), &json!({ "type": "test" }))
            .await?,
        (StatusCode::UNPROCESSABLE_ENTITY, NOT_THEIRS.to_string())
    );
    // Refused, nothing was queued, asked or kept.
    assert!(api.requests().is_empty());
    assert!(server.runs(connection).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn run_now_queues_the_run_asked_for_and_refuses_what_cannot_be_one() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    let crowdsec = server.connect("crowdsec", json!({}), json!({})).await?;
    let router = serve(&server, &okta(Vec::new()));
    let (user, project) = (Uuid::new_v4(), server.project.to_string());
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'ada@example.com', 'ada', 'System', NOW(), NOW())"#,
    )
    .bind(user)
    .execute(&server.pool)
    .await?;
    let user_id = user.to_string();
    let admin = Asking {
        router: router.clone(),
        headers: member_headers(&user_id, &project, "SecurityAdmin"),
    };
    let run = format!("{connection}/run");
    for (route, body, refusal) in [
        (
            "not-a-uuid/run",
            json!({ "type": "test" }),
            "A valid connection ID is required.",
        ),
        (&run, json!([]), "A connection operation is required."),
        (
            &run,
            json!({ "type": "sweep" }),
            "Choose test, poll, preview, or backfill.",
        ),
        (
            &run,
            json!({ "type": "preview" }),
            "Valid startTime and endTime timestamps with timezones are required.",
        ),
    ] {
        assert_eq!(admin.refusal(route, &body).await?, bad_data(refusal));
    }
    assert_eq!(
        admin
            .refusal(&format!("{crowdsec}/run"), &json!({ "type": "poll" }))
            .await?,
        bad_data("This connection's alerts are sent to OneUptime as they happen, so there is nothing to poll, preview or import.")
    );
    assert!(server.runs(connection).await?.is_empty());

    let (start, end) = (iso(minutes_ago(120)), iso(minutes_ago(60)));
    let asked = json!({ "type": "backfill", "startTime": start, "endTime": end, "other": 1 });
    let response = admin.post(&run, &asked).await?;
    assert_eq!(response.status, StatusCode::OK);
    let runs = server.runs(connection).await?;
    assert_eq!(runs.len(), 1);
    assert_eq!(response.json()?, json!({ "runId": runs[0]["_id"] }));
    assert_eq!(
        (text(&runs[0], "type"), text(&runs[0], "status")),
        ("backfill", "queued")
    );
    assert_eq!(text(&runs[0], "requestedByUserId"), user_id);
    assert_eq!(
        runs[0]["request"],
        json!({ "type": "backfill", "startTime": start, "endTime": end, "scheduled": false })
    );

    // One at a time; and a person's to ask, not an API key's.
    assert_eq!(
        admin.refusal(&run, &json!({ "type": "poll" })).await?,
        bad_data("This connection already has a queued or running operation. Open run history for its progress.")
    );
    let key = Asking {
        router,
        headers: api_key_headers(&project),
    };
    assert_eq!(
        key.refusal(&run, &json!({ "type": "poll" })).await?,
        (StatusCode::UNPROCESSABLE_ENTITY, NOT_THEIRS.to_string())
    );
    Ok(())
}

#[tokio::test]
async fn a_test_of_a_connection_is_kept_only_when_it_was_tested_as_it_is() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server.connect_okta().await?;
    let before = server.connection(connection).await?;
    let api = okta(vec![okta_event("A1", minutes_ago(10))]);
    let (user, project) = (Uuid::new_v4().to_string(), server.project.to_string());
    let admin = Asking {
        router: serve(&server, &api),
        headers: member_headers(&user, &project, "ProjectAdmin"),
    };

    let response = admin
        .post("test", &json!({ "connectionId": connection }))
        .await?;
    let report = response.json()?;
    assert_eq!(response.status, StatusCode::OK, "{report}");
    assert!(!report.to_string().contains(OKTA_TOKEN));
    assert_eq!(text(&report, "provider"), "okta");
    let checks: Vec<(&str, &str)> = report["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|check| (text(check, "key"), text(check, "status")))
        .collect();
    // Okta is fine; OneUptime is not: no process takes the queue's jobs or polls on schedule, and
    // the connection, an hour old, was never polled.
    assert_eq!(checks[0], ("configuration", "pass"));
    assert_eq!(
        checks[checks.len() - 4..],
        [
            ("worker-consumers", "fail"),
            ("scheduler", "fail"),
            ("storage", "pass"),
            ("connection-schedule", "fail")
        ]
    );
    assert!(
        checks[1..checks.len() - 4]
            .iter()
            .all(|(_, status)| *status == "pass"),
        "{checks:?}"
    );
    assert_eq!(text(&report, "status"), "fail");
    assert_eq!(
        text(&report, "summary"),
        "3 checks failed: Background workers, Poll scheduler, Scheduled polling. Follow the remediation under each failed check."
    );

    // In its history, and nothing else of it changed.
    let runs = server.runs(connection).await?;
    assert_eq!(runs.len(), 1);
    assert_eq!(
        (text(&runs[0], "type"), text(&runs[0], "status")),
        ("test", "failed")
    );
    assert_eq!(text(&runs[0], "error"), text(&report, "summary"));
    assert_eq!(runs[0]["result"], report);
    assert_eq!(server.connection(connection).await?, before);
    assert!(server.events().await?.is_empty());

    // Over it, non-target edits reuse the stored token and are not kept.
    let sent = |api: &Arc<FakeApi>| {
        api.requests()
            .last()
            .map(|r| {
                (
                    r.url.clone(),
                    r.header_value("authorization")
                        .unwrap_or_default()
                        .to_string(),
                )
            })
            .unwrap_or_default()
    };
    let edited_same_target = json!({
        "connectionId": connection,
        "alertingOnly": false,
        "secrets": { "apiToken": "" }
    });
    assert_eq!(
        admin.post("test", &edited_same_target).await?.status,
        StatusCode::OK
    );
    let (url, authorization) = sent(&api);
    assert!(url.starts_with("https://acme.okta.com/"), "{url}");
    assert_eq!(authorization, format!("SSWS {OKTA_TOKEN}"));

    // Overriding the target host (`orgUrl`) MUST drop stored secrets (A4-T5-05) so the stored
    // token is never sent to an attacker-chosen host; re-entering a token tests the new host.
    let before_override = api.requests().len();
    let edited_host_without_secret = json!({
        "connectionId": connection,
        "config": { "orgUrl": "https://new.okta.com" },
        "secrets": { "apiToken": "" }
    });
    assert_eq!(
        admin.refusal("test", &edited_host_without_secret).await?,
        bad_data("API token is required for Okta System Log.")
    );
    assert_eq!(api.requests().len(), before_override);

    let edited_host_with_secret = json!({
        "connectionId": connection,
        "config": { "orgUrl": "https://new.okta.com" },
        "secrets": { "apiToken": "new-okta-token" }
    });
    assert_eq!(
        admin.post("test", &edited_host_with_secret).await?.status,
        StatusCode::OK
    );
    let (url, authorization) = sent(&api);
    assert!(url.starts_with("https://new.okta.com/"), "{url}");
    assert_eq!(authorization, "SSWS new-okta-token");
    // The stored token typed again is not said to be the stored one.
    let guessed = json!({ "connectionId": connection, "secrets": { "apiToken": OKTA_TOKEN } });
    assert_eq!(admin.post("test", &guessed).await?.status, StatusCode::OK);
    assert_eq!(server.runs(connection).await?.len(), 1);

    for (body, refusal) in [
        (
            json!({ "connectionId": connection, "secrets": { "apiToken": null } }),
            "API token is required for Okta System Log.",
        ),
        (
            json!({ "connectionId": connection, "alertingOnly": "yes" }),
            "Alerting records only must be true or false.",
        ),
        (
            json!({ "connectionId": "7" }),
            "A valid connection ID is required.",
        ),
    ] {
        let asked = api.requests().len();
        assert_eq!(admin.refusal("test", &body).await?, bad_data(refusal));
        assert_eq!(api.requests().len(), asked);
    }
    Ok(())
}

#[tokio::test]
async fn settings_never_saved_are_tested_and_leave_nothing() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let api = FakeApi::new(|_, _| {
        Ok(answer(
            401,
            &json!({ "errorCode": "E0000011", "errorSummary": "Invalid token provided" }),
        ))
    });
    let (user, project) = (Uuid::new_v4().to_string(), server.project.to_string());
    let admin = Asking {
        router: serve(&server, &api),
        headers: member_headers(&user, &project, "SecurityAdmin"),
    };
    let unsaved = json!({
        "provider": "okta",
        "config": { "orgUrl": OKTA_URL },
        "secrets": { "apiToken": OKTA_TOKEN }
    });
    let report = admin.post("test", &unsaved).await?.json()?;
    let status_of = |key: &str| {
        report["checks"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|check| text(check, "key") == key)
            .map(|check| text(check, "status").to_string())
    };
    assert_eq!(status_of("configuration").as_deref(), Some("pass"));
    assert_eq!(status_of("authentication").as_deref(), Some("fail"));
    // It has no schedule to be late on.
    assert_eq!(status_of("connection-schedule"), None);
    assert!(!report.to_string().contains(OKTA_TOKEN));
    let kept = r#"SELECT to_jsonb(r) FROM "SecurityEventConnectionRun" r"#;
    assert!(server.rows(kept).await?.is_empty());

    // A key that is no key is refused as a save refuses it, and nothing is asked of Google.
    let asked = api.requests().len();
    let keyless = json!({
        "provider": "google-secops",
        "config": { "region": "us", "instanceResourceName": "projects/p/locations/us/instances/i" },
        "secrets": { "serviceAccountJson": "{}" }
    });
    assert_eq!(
        admin.refusal("test", &keyless).await?,
        bad_data("Service account JSON must contain client_email and private_key as strings.")
    );
    assert_eq!(api.requests().len(), asked);

    for (route, change, refusal) in [
        (
            "test",
            json!({ "provider": "acme" }),
            "Provider must be one of the supported security event connectors.",
        ),
        (
            "test",
            json!({ "secrets": {} }),
            "API token is required for Okta System Log.",
        ),
        (
            "field-choices",
            json!({}),
            "Okta System Log has no settings to choose from its own lists.",
        ),
    ] {
        let mut body = unsaved.clone();
        if let (Some(body), Some(change)) = (body.as_object_mut(), change.as_object()) {
            body.extend(change.clone());
        }
        assert_eq!(admin.refusal(route, &body).await?, bad_data(refusal));
    }
    Ok(())
}

#[tokio::test]
async fn a_crowdsec_test_asks_its_local_api_and_says_whether_an_alert_has_arrived() -> TestResult {
    const LAPI: &str = "https://lapi.example.com:8080";
    const PASSWORD: &str = "Rv8n2Qw7xKp4Lm9ZtY3sB6dF";
    let server = ou_testkit::or_skip!(server().await?);
    let connection = server
        .connect(
            "crowdsec",
            json!({ "lapiUrl": LAPI, "machineId": "oneuptime" }),
            json!({ "password": PASSWORD }),
        )
        .await?;
    // The Local API: healthy, a machine that signs in, no allowlist.
    let token = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJpZCI6Im9uZXVwdGltZSJ9.signature";
    let api = FakeApi::new(move |request, _| {
        let path = url::Url::parse(&request.url)
            .map(|url| url.path().to_owned())
            .unwrap_or_default();
        Ok(match path.as_str() {
            "/health" => answer(200, &json!({ "status": "up" })),
            "/v1/watchers/login" => answer(200, &json!({ "code": 200, "token": token })),
            "/v1/allowlists" => answer(200, &json!([])),
            _ => answer(404, &json!({ "message": "404 page not found" })),
        })
    });
    let (user, project) = (Uuid::new_v4().to_string(), server.project.to_string());
    let admin = Asking {
        router: serve(&server, &api),
        headers: member_headers(&user, &project, "SecurityAdmin"),
    };

    let response = admin
        .post("test", &json!({ "connectionId": connection }))
        .await?;
    let report = response.json()?;
    assert_eq!(response.status, StatusCode::OK, "{report}");
    assert!(!report.to_string().contains(PASSWORD));
    assert_eq!(text(&report, "provider"), "crowdsec");
    let checks: Vec<(&str, &str)> = report["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|check| (text(check, "key"), text(check, "status")))
        .collect();
    // Its Local API was asked; no poll is late, as none is ever made; and no alert came yet.
    assert_eq!(
        checks[..4],
        [
            ("configuration", "pass"),
            ("reachability", "pass"),
            ("authentication", "pass"),
            ("allowlists", "pass"),
        ],
        "{checks:?}"
    );
    assert!(
        !checks.iter().any(|(key, _)| *key == "scheduler"),
        "{checks:?}"
    );
    let last = report["checks"]
        .as_array()
        .and_then(|checks| checks.last())
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        text(&last, "message"),
        "No alert has arrived through this connection yet."
    );
    let asked: Vec<String> = api
        .requests()
        .iter()
        .map(|request| request.url.clone())
        .collect();
    assert_eq!(
        asked,
        [
            format!("{LAPI}/health"),
            format!("{LAPI}/v1/watchers/login"),
            format!("{LAPI}/v1/allowlists?with_content=true"),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn crowdsec_lift_ban_enforces_permissions_protections_and_deletes_decisions_on_lapi(
) -> TestResult {
    const LAPI: &str = "https://lapi.example.com:8080";
    const MACHINE: &str = "oneuptime-lift";
    const PASSWORD: &str = "secret-lift-password-1234";
    const LIFT_REFUSED: &str = "Project Owners, Project Admins and Security Admins can lift CrowdSec's bans through a connection. Ask one of them, or lift it on the CrowdSec host.";

    let server = ou_testkit::or_skip!(server().await?);
    let user = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, 'lift@example.com', 'lift', 'System', NOW(), NOW())"#,
    )
    .bind(user)
    .execute(&server.pool)
    .await?;

    // Protect 203.0.113.10 as one of the project's own addresses.
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" (
               "_id", "projectId", "entityType", "value", "description",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'IP Address', '203.0.113.10', 'Primary proxy', 1, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(server.project)
    .execute(&server.pool)
    .await?;

    // Create a SecurityCase to verify timeline logging.
    let status_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCaseStatus" WHERE "projectId" = $1 LIMIT 1"#,
    )
    .bind(server.project)
    .fetch_one(&server.pool)
    .await?;
    let priority_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCasePriority" WHERE "projectId" = $1 LIMIT 1"#,
    )
    .bind(server.project)
    .fetch_one(&server.pool)
    .await?;
    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "title", "securityCaseStatusId",
               "securityCasePriorityId", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Own address banned', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(server.project)
    .bind(status_id)
    .bind(priority_id)
    .execute(&server.pool)
    .await?;

    let crowdsec_off = server
        .connect(
            "crowdsec",
            json!({ "lapiUrl": LAPI, "machineId": MACHINE, "blockIndicators": false }),
            json!({ "password": PASSWORD }),
        )
        .await?;
    let crowdsec_on = server
        .connect(
            "crowdsec",
            json!({ "lapiUrl": LAPI, "machineId": MACHINE, "blockIndicators": true }),
            json!({ "password": PASSWORD }),
        )
        .await?;

    let deleted = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let deleted_in_api = Arc::clone(&deleted);
    let api = FakeApi::new(move |request, _| {
        let path = request.url.strip_prefix(LAPI).unwrap_or(&request.url);
        if path == "/v1/watchers/login" {
            return Ok(answer(200, &json!({ "token": "lapi-jwt-tok" })));
        }
        if path.starts_with("/v1/alerts?") {
            return Ok(answer(
                200,
                &json!([{
                    "id": 50,
                    "decisions": [
                        { "id": 701, "type": "ban", "scope": "Ip", "value": "203.0.113.10", "origin": "crowdsec", "scenario": "crowdsecurity/http-probing", "duration": "3h" },
                        { "id": 702, "type": "ban", "scope": "Ip", "value": "203.0.113.10", "origin": "cscli", "scenario": "oneuptime/blocklist", "duration": "3h" }
                    ]
                }]),
            ));
        }
        if let Some(id) = path.strip_prefix("/v1/decisions/") {
            deleted_in_api.lock().push(id.to_owned());
            return Ok(answer(200, &json!({ "nbDeleted": "1" })));
        }
        Ok(answer(404, &json!({ "message": "unexpected" })))
    });

    let router = serve(&server, &api);
    let (user_str, project_str) = (user.to_string(), server.project.to_string());
    let viewer = Asking {
        router: router.clone(),
        headers: member_headers(&user_str, &project_str, "SecurityViewer"),
    };
    assert_eq!(
        viewer
            .refusal(
                &format!("{crowdsec_on}/crowdsec/lift-ban"),
                &json!({ "value": "203.0.113.10" }),
            )
            .await?,
        (StatusCode::UNPROCESSABLE_ENTITY, LIFT_REFUSED.to_string())
    );

    let admin = Asking {
        router,
        headers: member_headers(&user_str, &project_str, "SecurityAdmin"),
    };
    // Invalid address, blocking-off connection, and non-own address are refused without calling LAPI.
    assert_eq!(
        admin
            .refusal(
                &format!("{crowdsec_on}/crowdsec/lift-ban"),
                &json!({ "value": "nope" })
            )
            .await?,
        bad_data("Name the address or range whose CrowdSec ban to lift, such as 203.0.113.10.")
    );
    let off_refusal = admin
        .refusal(
            &format!("{crowdsec_off}/crowdsec/lift-ban"),
            &json!({ "value": "203.0.113.10" }),
        )
        .await?;
    assert_eq!(off_refusal.0, StatusCode::BAD_REQUEST);
    assert!(
        off_refusal
            .1
            .contains("Block addresses with CrowdSec is on"),
        "{}",
        off_refusal.1
    );
    let foreign_refusal = admin
        .refusal(
            &format!("{crowdsec_on}/crowdsec/lift-ban"),
            &json!({ "value": "198.51.100.77" }),
        )
        .await?;
    assert_eq!(foreign_refusal.0, StatusCode::BAD_REQUEST);
    assert!(
        foreign_refusal
            .1
            .contains("your own addresses only, and 198.51.100.77 is not one of them"),
        "{}",
        foreign_refusal.1
    );
    assert!(api.requests().is_empty());

    // Happy path: lifts decision 701 (skips OneUptime's 702) and writes a timeline item on the case.
    let response = admin
        .post(
            &format!("{crowdsec_on}/crowdsec/lift-ban"),
            &json!({ "value": "203.0.113.10", "securityCaseId": case_id }),
        )
        .await?;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()?, json!({ "ended": 1 }));
    assert_eq!(*deleted.lock(), vec!["701".to_owned()]);

    let feed_items = server
        .rows(&format!(
            r#"SELECT to_jsonb(f) FROM "SecurityCaseFeed" f WHERE "securityCaseId" = '{case_id}'"#
        ))
        .await?;
    assert_eq!(feed_items.len(), 1, "{feed_items:?}");
    assert_eq!(
        text(&feed_items[0], "feedInfoInMarkdown"),
        "Lifted CrowdSec's ban of `203.0.113.10` through the connection **Production**: 1 decision ended."
    );
    assert_eq!(
        text(&feed_items[0], "securityCaseFeedEventType"),
        "ResponseAction"
    );
    Ok(())
}

#[tokio::test]
async fn cloudflare_blocking_routes_check_turn_on_put_back_and_turn_off_with_reconcile_jobs(
) -> TestResult {
    const ACCOUNT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const ZONE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const OLD_TOKEN: &str = "cf_old_token_012345678901234567890123456";
    const NEW_TOKEN: &str = "cf_new_token_987654321098765432109876543";
    const BLOCKING_REFUSED: &str =
        "Project Owners, Project Admins and Security Admins can turn blocking on and off.";

    let server = ou_testkit::or_skip!(server().await?);
    let user = Uuid::new_v4().to_string();
    let project = server.project.to_string();
    let other_project = add_project(&server.pool).await?.to_string();

    let cf_conn = server
        .connect(
            "cloudflare",
            json!({ "accountId": ACCOUNT }),
            json!({ "apiToken": OLD_TOKEN }),
        )
        .await?;
    let okta_conn = server.connect_okta().await?;

    let api = FakeApi::new(move |request, _| {
        let auth = request.header_value("Authorization").unwrap_or_default();
        let has_write = auth == format!("Bearer {NEW_TOKEN}");
        let path = request
            .url
            .strip_prefix("https://api.cloudflare.com/client/v4")
            .unwrap_or(&request.url);
        let method = request.method.as_str();
        if method == "GET" && (path == "/zones" || path.starts_with("/zones?")) {
            return Ok(answer(
                200,
                &json!({
                    "success": true,
                    "result": [{
                        "id": ZONE,
                        "name": "example.com",
                        "status": "active",
                        "account": { "id": ACCOUNT, "name": "Acme" },
                        "plan": { "name": "Pro Website", "legacy_id": "pro" }
                    }],
                    "result_info": { "page": 1, "total_pages": 1 }
                }),
            ));
        }
        if method == "GET" && path == format!("/accounts/{ACCOUNT}/rules/lists") {
            return Ok(answer(200, &json!({ "success": true, "result": [] })));
        }
        if method == "GET"
            && path
                == format!("/zones/{ZONE}/rulesets/phases/http_request_firewall_custom/entrypoint")
        {
            return Ok(answer(
                404,
                &json!({
                    "success": false,
                    "errors": [{ "code": 10003, "message": "not found" }]
                }),
            ));
        }
        if method == "POST" && path == format!("/accounts/{ACCOUNT}/rules/lists") {
            return Ok(answer(
                if has_write { 400 } else { 403 },
                &json!({
                    "success": false,
                    "errors": [{ "code": 10000, "message": "probe" }]
                }),
            ));
        }
        if method == "POST" && path == format!("/zones/{ZONE}/rulesets") {
            return Ok(answer(
                if has_write { 400 } else { 403 },
                &json!({
                    "success": false,
                    "errors": [{ "code": 10000, "message": "probe" }]
                }),
            ));
        }
        if method == "POST" && path == format!("/accounts/{ACCOUNT}/firewall/access_rules/rules") {
            // Optional ASN access rules missing -> advisory warning only; still ready!
            return Ok(answer(
                403,
                &json!({
                    "success": false,
                    "errors": [{ "code": 10000, "message": "Authentication error" }]
                }),
            ));
        }
        Ok(answer(
            404,
            &json!({ "error": format!("unexpected {method} {path}") }),
        ))
    });

    let router = serve(&server, &api);
    let viewer = Asking {
        router: router.clone(),
        headers: member_headers(&user, &project, "SecurityViewer"),
    };
    assert_eq!(
        viewer
            .refusal(&format!("{cf_conn}/blocking/check"), &json!({}))
            .await?,
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            BLOCKING_REFUSED.to_string()
        )
    );
    let other_owner = Asking {
        router: router.clone(),
        headers: member_headers(&user, &other_project, "ProjectOwner"),
    };
    assert_eq!(
        other_owner
            .refusal(&format!("{cf_conn}/blocking/check"), &json!({}))
            .await?,
        (StatusCode::UNPROCESSABLE_ENTITY, NOT_THEIRS.to_string())
    );

    let admin = Asking {
        router,
        headers: member_headers(&user, &project, "SecurityAdmin"),
    };
    // Invalid action & non-Cloudflare connection refused.
    assert_eq!(
        admin
            .refusal(&format!("{cf_conn}/blocking/bogus"), &json!({}))
            .await?,
        bad_data("Blocking has no \"bogus\": choose check, turn-on, turn-off or put-back.")
    );
    assert_eq!(
        admin
            .refusal(&format!("{okta_conn}/blocking/check"), &json!({}))
            .await?,
        bad_data("Blocking addresses is available on Cloudflare connections only.")
    );

    // 1. Check with old read-only token -> isReady=false; turn-on leaves blockingSettings untouched.
    let check_old = admin
        .post(&format!("{cf_conn}/blocking/check"), &json!({}))
        .await?;
    assert_eq!(check_old.status, StatusCode::OK);
    assert_eq!(check_old.json()?["isReady"], json!(false));

    let turn_on_old = admin
        .post(&format!("{cf_conn}/blocking/turn-on"), &json!({}))
        .await?;
    assert_eq!(turn_on_old.status, StatusCode::OK);
    assert_eq!(turn_on_old.json()?["isOn"], json!(false));
    assert!(server.connection(cf_conn).await?["blockingSettings"].is_null());

    // 2. Turn on with pasted token -> ready (even with advisory ASN warning), saves token, enables
    //    blockingSettings, and queues SecurityBlocklist:ReconcileProject!
    let turn_on_new = admin
        .post(
            &format!("{cf_conn}/blocking/turn-on"),
            &json!({
                "zoneIds": [ZONE],
                "secrets": { "apiToken": NEW_TOKEN }
            }),
        )
        .await?;
    assert_eq!(turn_on_new.status, StatusCode::OK);
    let body = turn_on_new.json()?;
    assert_eq!(body["isOn"], json!(true), "{body}");

    let row = server.connection(cf_conn).await?;
    assert_eq!(row["blockingSettings"]["isEnabled"], json!(true));
    assert_eq!(row["blockingSettings"]["zoneIds"], json!([ZONE]));
    assert!(row["blockingSettings"]["turnedOnAt"].as_str().is_some());
    assert!(row["blockingSettings"]["setupRequestedAt"]
        .as_str()
        .is_some());

    // Check that the pasted token was persisted (subsequent check without pasted secrets succeeds!).
    let check_saved = admin
        .post(
            &format!("{cf_conn}/blocking/check"),
            &json!({ "zoneIds": [ZONE] }),
        )
        .await?;
    assert_eq!(check_saved.status, StatusCode::OK);
    assert_eq!(check_saved.json()?["isReady"], json!(true));

    // Verify SecurityBlocklist:ReconcileProject job was queued.
    let jobs = server
        .rows(r#"SELECT "payload" FROM "ou_jobs" WHERE "payload"->>'jobName' = 'SecurityBlocklist:ReconcileProject'"#)
        .await?;
    assert!(
        !jobs.is_empty(),
        "expected SecurityBlocklist:ReconcileProject job"
    );

    // 3. Put It Back records setupZoneIds and setupRequestedAt.
    let put_back = admin
        .post(
            &format!("{cf_conn}/blocking/put-back"),
            &json!({ "zoneIds": [ZONE] }),
        )
        .await?;
    assert_eq!(put_back.status, StatusCode::OK);
    assert_eq!(put_back.json()?, json!({ "isOn": true }));
    let row = server.connection(cf_conn).await?;
    assert_eq!(row["blockingSettings"]["setupZoneIds"], json!([ZONE]));

    // 4. Turn off requires boolean removeFromCloudflare; when true, sets removalRequestedAt.
    assert_eq!(
        admin
            .refusal(&format!("{cf_conn}/blocking/turn-off"), &json!({}))
            .await?,
        bad_data("Say whether OneUptime removes its lists and rules from Cloudflare: removeFromCloudflare must be true or false.")
    );
    let turn_off = admin
        .post(
            &format!("{cf_conn}/blocking/turn-off"),
            &json!({ "removeFromCloudflare": true }),
        )
        .await?;
    assert_eq!(turn_off.status, StatusCode::OK);
    assert_eq!(turn_off.json()?, json!({ "isOn": false }));
    let row = server.connection(cf_conn).await?;
    assert_eq!(row["blockingSettings"]["isEnabled"], json!(false));
    assert!(row["blockingSettings"]["removalRequestedAt"]
        .as_str()
        .is_some());

    // 5. Put It Back while off is refused.
    assert_eq!(
        admin
            .refusal(&format!("{cf_conn}/blocking/put-back"), &json!({}))
            .await?,
        bad_data("Blocking at Cloudflare is off for this connection. Turn it on to set it up.")
    );
    Ok(())
}
