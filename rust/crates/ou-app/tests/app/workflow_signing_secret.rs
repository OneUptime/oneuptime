//! A workflow that starts on an event of Huntress keeps the signing secret of Huntress's endpoint,
//! which OneUptime never gives back: a save that holds none leaves the one it has (#17267).

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::Utc;
use ou_crypto::hmac_sha256_bytes;
use serde_json::json;
use uuid::Uuid;

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, send, signed_in_owner, Services,
    TestResult,
};

/// What the endpoint signs with, and the signing secret Huntress shows for it.
const SIGNING_KEY: [u8; 24] = [1; 24];
const SIGNING_SECRET: &str = "whsec_AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB";

#[test]
fn a_workflow_saved_without_its_signing_secret_still_starts_on_a_signed_event() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let project = project.to_string();
        let as_owner = [("cookie", cookie.as_str()), ("tenantid", project.as_str())];

        let workflow = json!({ "data": {
            "projectId": project,
            "name": "Huntress",
            "isEnabled": true,
            "webhookSigningSecret": SIGNING_SECRET,
            "graph": { "nodes": [{ "id": "trigger", "data": {
                "id": "huntress-1",
                "componentType": "Trigger",
                "nodeType": "Node",
                "metadataId": "huntress-incident-report",
                "arguments": {},
            }}], "edges": [] },
        }});
        let made = post_json(&server.router, "/api/workflow", &workflow, &as_owner).await?;
        assert_eq!(made.status, StatusCode::OK, "{}", made.body);
        let made = made.json()?;
        let id = made["_id"].as_str().ok_or("the workflow has no id")?;

        // As a client saves a workflow that sends every field, with null for what it does not know.
        let saved = Request::builder()
            .method(Method::PUT)
            .uri(format!("/api/workflow/{id}"))
            .header("content-type", "application/json")
            .header("cookie", cookie.as_str())
            .header("tenantid", project.as_str())
            .body(Body::from(
                json!({ "data": { "name": "Huntress incidents", "webhookSigningSecret": null } })
                    .to_string(),
            ))?;
        let saved = send(&server.router, saved).await?;
        assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);

        let select = json!({ "select": { "name": true, "webhookSecretKey": true } });
        let path = format!("/api/workflow/{id}/get-item");
        let read = post_json(&server.router, &path, &select, &as_owner).await?;
        let read = read.json()?;
        assert_eq!(read["name"], "Huntress incidents");
        let key = read["webhookSecretKey"].as_str().ok_or("no key")?;
        let event = json!({ "event_type": "incident_report.created", "id": 7 });
        let sent_at = Utc::now().timestamp().to_string();
        let signed = format!("msg_1.{sent_at}.{event}");
        let signature: String = sqlx::query_scalar("SELECT 'v1,' || encode($1, 'base64')")
            .bind(hmac_sha256_bytes(&SIGNING_KEY, signed.as_bytes()).to_vec())
            .fetch_one(&pool)
            .await?;
        let headers = [
            ("svix-id", "msg_1"),
            ("svix-timestamp", sent_at.as_str()),
            ("svix-signature", signature.as_str()),
        ];
        let path = format!("/workflow/huntress/{key}");
        let told = post_json(&server.router, &path, &event, &headers).await?;
        assert_eq!(told.status, StatusCode::OK, "{}", told.body);
        let runs: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "WorkflowLog" WHERE "workflowId" = $1::uuid"#,
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(runs, 1, "{}", told.body);
        Ok(())
    })
}
