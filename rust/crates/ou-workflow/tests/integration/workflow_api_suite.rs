//! Comprehensive HTTP integration tests for `ou-workflow` (`build_router`).

use axum::{
    body::Body,
    http::{header, Method, Request, StatusCode},
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use hmac::{Hmac, Mac};
use http_body_util::BodyExt as _;
use ou_config::js_json;
use ou_http_kit::{encode_cluster_key_header_value, sign_oneuptime_webhook, CLUSTER_KEY_HEADER};
use ou_workflow::{
    build_router, AuthenticatedMember, ExecuteWorkflowRequest, InMemoryBaseModelStore,
    InMemoryWorkflowQueue, InMemoryWorkflowStore, WorkflowDefinition, WorkflowEdge, WorkflowEngine,
    WorkflowGraph, WorkflowLogRecord, WorkflowNode, WorkflowRunAs, WorkflowState, WorkflowStatus,
    WorkflowStepTraceEntry, WorkflowStore,
};
use serde_json::{json, Map, Value};
use sha2::Sha256;
use std::sync::Arc;
use tower::ServiceExt as _;

const TEST_CLUSTER_KEY: &str = "prod-random-cluster-key-987654321";

fn setup_state() -> (
    Arc<WorkflowState>,
    Arc<InMemoryWorkflowStore>,
    Arc<InMemoryWorkflowQueue>,
    Arc<InMemoryBaseModelStore>,
) {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let models = Arc::new(InMemoryBaseModelStore::default());
    let state = Arc::new(WorkflowState::in_memory(
        TEST_CLUSTER_KEY,
        Arc::clone(&store),
        Arc::clone(&queue),
        Arc::clone(&models),
    ));
    state.register_member_token(
        "tok-runner",
        AuthenticatedMember {
            user_id: Some("user-1".to_string()),
            api_key_id: None,
            project_id: "proj-1".to_string(),
            can_run_workflows: true,
            can_edit_workflows: true,
            can_read_logs: true,
        },
    );
    state.register_member_token(
        "tok-viewer",
        AuthenticatedMember {
            user_id: Some("user-2".to_string()),
            api_key_id: None,
            project_id: "proj-1".to_string(),
            can_run_workflows: false,
            can_edit_workflows: false,
            can_read_logs: true,
        },
    );
    (state, store, queue, models)
}

async fn read_json(resp: axum::response::Response) -> Result<Value, Box<dyn std::error::Error>> {
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok(serde_json::from_slice(&bytes)?)
}

fn encoded_ck() -> Result<String, Box<dyn std::error::Error>> {
    Ok(encode_cluster_key_header_value(TEST_CLUSTER_KEY)?)
}

fn make_wf(id: &str, trigger_id: &str) -> WorkflowDefinition {
    WorkflowDefinition {
        id: id.to_string(),
        project_id: "proj-1".to_string(),
        name: format!("wf-{id}"),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some(trigger_id.to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: Some(format!("sec-{id}")),
        webhook_signing_secret: None,
        incoming_email_secret_key: Some(format!("email-sec-{id}")),
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph {
            nodes: vec![WorkflowNode {
                id: "t1".to_string(),
                component_id: trigger_id.to_string(),
                is_trigger: true,
                arguments: Map::new(),
                title: None,
            }],
            edges: vec![],
        },
    }
}

#[tokio::test]
async fn update_manual_run_csrf_run_again_run_step_samples_records_and_schema(
) -> Result<(), Box<dyn std::error::Error>> {
    let (state, store, queue, models) = setup_state();
    let app = build_router(Arc::clone(&state));

    let mut sched_wf = make_wf("00000000-0000-4000-8000-00000000005c", "schedule");
    sched_wf
        .trigger_arguments
        .insert("schedule".to_string(), json!("*/5 * * * *"));
    store.upsert_workflow(sched_wf);

    let inc_wf = make_wf("00000000-0000-4000-8000-0000000000ec", "incident-on-create");
    store.upsert_workflow(inc_wf);

    // 1. POST /workflow/update/{workflowId} requires valid ClusterKey (Node's
    // ClusterKeyAuthorization refuses with a 400, BadDataException)
    let no_ck = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/update/00000000-0000-4000-8000-00000000005c")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(no_ck.status(), StatusCode::BAD_REQUEST);

    let bad_ck = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/update/00000000-0000-4000-8000-00000000005c")
                .header(CLUSTER_KEY_HEADER, "wrong-key")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(bad_ck.status(), StatusCode::BAD_REQUEST);

    let ok_upd = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/update/00000000-0000-4000-8000-00000000005c")
                .header(CLUSTER_KEY_HEADER, encoded_ck()?)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(ok_upd.status(), StatusCode::OK);
    assert_eq!(
        state.reconciled_schedule("00000000-0000-4000-8000-00000000005c"),
        Some(Some("*/5 * * * *".to_string()))
    );

    // 2. POST-only CSRF guard on /workflow/manual/run/{workflowId}: GET returns 405!
    let csrf_get = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/workflow/manual/run/00000000-0000-4000-8000-00000000005c")
                .header(header::AUTHORIZATION, "Bearer tok-runner")
                .header("tenantid", "proj-1")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(csrf_get.status(), StatusCode::METHOD_NOT_ALLOWED);

    // Unauthenticated & viewer-without-run-permission refused
    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/manual/run/00000000-0000-4000-8000-00000000005c")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"data":{}}"#))?,
        )
        .await?;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let viewer_refused = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/manual/run/00000000-0000-4000-8000-00000000005c")
                .header(header::AUTHORIZATION, "Bearer tok-viewer")
                .header("tenantid", "proj-1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"data":{}}"#))?,
        )
        .await?;
    assert_eq!(viewer_refused.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let manual_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/manual/run/00000000-0000-4000-8000-00000000005c")
                .header(header::AUTHORIZATION, "Bearer tok-runner")
                .header("tenantid", "proj-1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"data":{"x":1},"isDryRun":true}"#))?,
        )
        .await?;
    assert_eq!(manual_ok.status(), StatusCode::OK);
    let q_job = queue.pop_front().ok_or("missing manual job")?;
    // The workflow is on, so this is a run, not a test run (QueueWorkflow: isTestRun = !isEnabled).
    assert!(!q_job.request.is_test_run);
    assert!(q_job.request.is_dry_run);
    assert_eq!(q_job.request.data["x"], json!(1));

    // 3. POST /workflow/manual/run-again/{workflowLogId}
    let now = Utc::now();
    store
        .save_log(WorkflowLogRecord {
            id: "log-prev-1".to_string(),
            project_id: "proj-1".to_string(),
            workflow_id: "00000000-0000-4000-8000-00000000005c".to_string(),
            workflow_status: WorkflowStatus::Success,
            logs: String::new(),
            step_trace: std::iter::once(WorkflowStepTraceEntry {
                node_id: "t1".to_string(),
                component_id: "schedule".to_string(),
                status: "Success".to_string(),
                execute_port: "execute".to_string(),
                return_values: json!({ "safe": "ok", "apiToken": "should-be-masked" }).into(),
                started_at: now,
                completed_at: now,
                ..WorkflowStepTraceEntry::default()
            })
            .collect(),
            trigger_values: json!({ "replay": 99 }).into(),
            resume_data: None,
            resume_at: None,
            created_at: now,
            started_at: Some(now),
            updated_at: now,
            completed_at: Some(now),
            started_by_user_id: None,
            run_as: WorkflowRunAs::Default,
            run_as_given_by_user_id: None,
            run_as_given_by_api_key_id: None,
            run_as_given_by_api_key_name: None,
            is_test_run: false,
            is_dry_run: false,
        })
        .await?;

    let again_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/manual/run-again/log-prev-1")
                .header(header::AUTHORIZATION, "Bearer tok-runner")
                .header("tenantid", "proj-1")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(again_ok.status(), StatusCode::OK);
    let replay_job = queue.pop_front().ok_or("missing replay job")?;
    assert_eq!(replay_job.request.data["replay"], json!(99));

    // 4. POST /workflow/run-step/{workflowId}
    let run_step = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/run-step/00000000-0000-4000-8000-00000000005c")
                .header(header::AUTHORIZATION, "Bearer tok-runner")
                .header("tenantid", "proj-1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"componentId":"step-2","pinnedStepOutputs":{"t1":{"val":7}}}"#,
                ))?,
        )
        .await?;
    assert_eq!(run_step.status(), StatusCode::OK);
    let step_job = queue.pop_front().ok_or("missing run-step job")?;
    assert_eq!(
        step_job.request.run_only_component_id.as_deref(),
        Some("step-2")
    );
    assert_eq!(step_job.request.pinned_step_outputs["t1"]["val"], json!(7));

    // 5. POST /workflow/step-samples/{workflowId} returns Node's Array<StepSample> wire format
    //    and hides secret-like keys without exposing their values
    let samples_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/step-samples/00000000-0000-4000-8000-00000000005c")
                .header(header::AUTHORIZATION, "Bearer tok-viewer")
                .header("tenantid", "proj-1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"componentIds":["t1"]}"#))?,
        )
        .await?;
    assert_eq!(samples_resp.status(), StatusCode::OK);
    let samples_json = read_json(samples_resp).await?;
    let samples_arr = samples_json["samples"]
        .as_array()
        .ok_or("samples must be a JSON array matching Node StepSamplesResponse")?;
    assert_eq!(samples_arr.len(), 1);
    assert_eq!(samples_arr[0]["componentId"], json!("t1"));
    assert_eq!(
        samples_arr[0]["returnValues"]["safe"]["kind"],
        json!("Text")
    );
    assert_eq!(
        samples_arr[0]["returnValues"]["safe"]["preview"],
        json!("\"ok\"")
    );
    assert_eq!(
        samples_arr[0]["returnValues"]["apiToken"]["isHidden"],
        json!(true)
    );
    assert!(samples_arr[0]["returnValues"]["apiToken"]["preview"].is_null());

    // 6. POST /workflow/run-records/{workflowId} reads the records with the caller's own
    //    permissions (`RunRecordSearch`, on PostgreSQL in workflow_run_records.rs): a member a
    //    test signs in by token holds none, so finds none - not even the public incident the
    //    workflow's own role would read.
    models.seed_record(
        "Incident",
        "proj-1",
        "inc-pub",
        Map::from_iter([("title".to_string(), json!("Public Outage"))]),
        false,
    );
    let records_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/run-records/00000000-0000-4000-8000-0000000000ec")
                .header(header::AUTHORIZATION, "Bearer tok-runner")
                .header("tenantid", "proj-1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"search":"outage"}"#))?,
        )
        .await?;
    assert_eq!(records_resp.status(), StatusCode::OK);
    assert_eq!(read_json(records_resp).await?, json!({ "records": [] }));

    // 7. GET /workflow/model-schema/{tableName} served straight from ou-schema-ir!
    let schema_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/workflow/model-schema/Incident?access=write")
                .header(header::AUTHORIZATION, "Bearer tok-viewer")
                .header("tenantid", "proj-1")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(schema_resp.status(), StatusCode::OK);
    let schema_json = read_json(schema_resp).await?;
    assert_eq!(schema_json["tableName"], json!("Incident"));
    assert!(!schema_json["columns"].as_array().ok_or("cols")?.is_empty());

    let missing_schema = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/workflow/model-schema/NoSuchTable")
                .header(header::AUTHORIZATION, "Bearer tok-viewer")
                .header("tenantid", "proj-1")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(missing_schema.status(), StatusCode::BAD_REQUEST);

    Ok(())
}

#[tokio::test]
async fn public_webhook_strips_cluster_key_answers_5_handshakes_and_refuses_signed_triggers(
) -> Result<(), Box<dyn std::error::Error>> {
    let (state, store, queue, _) = setup_state();
    let app = build_router(Arc::clone(&state));

    store.upsert_workflow(make_wf("wf-wh", "webhook"));
    store.upsert_workflow(make_wf("wf-huntress", "huntress-incident-report"));

    // 1. Public webhook MUST strip both `CLUSTER_KEY_HEADER` and `x-{CLUSTER_KEY_HEADER}`!
    let x_ck = format!("x-{CLUSTER_KEY_HEADER}");
    let trigger_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/trigger/sec-wf-wh?src=sns")
                .header(CLUSTER_KEY_HEADER, "leaked-internal-key")
                .header(x_ck.as_str(), "leaked-prefixed-key")
                .header("x-safe-header", "keep-me")
                .header(header::CONTENT_TYPE, "text/plain")
                .body(Body::from(r#"{"Type":"Notification","Message":"hi"}"#))?,
        )
        .await?;
    assert_eq!(trigger_resp.status(), StatusCode::OK);
    let queued = queue.pop_front().ok_or("missing webhook job")?;
    let hdrs = queued.request.data["request-headers"]
        .as_object()
        .ok_or("missing request-headers")?;
    assert!(!hdrs.contains_key(CLUSTER_KEY_HEADER));
    assert!(!hdrs.contains_key(&x_ck));
    assert_eq!(hdrs.get("x-safe-header"), Some(&"keep-me".into()));
    assert_eq!(
        queued.request.data["request-body"]["Type"],
        json!("Notification")
    );
    assert_eq!(queued.request.data["request-params"]["src"], json!("sns"));

    // 2. Refuses signed-webhook triggers (Huntress) on the unsigned route!
    let refuse_signed = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/trigger/sec-wf-huntress")
                .body(Body::from("{}"))?,
        )
        .await?;
    assert_eq!(refuse_signed.status(), StatusCode::BAD_REQUEST);

    // 3. All 5 Webhook Verification Handshakes (none of them enqueue a run!)
    // 3a. Azure Event Grid SubscriptionValidation
    let aeg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/trigger/sec-wf-wh")
                .header("aeg-event-type", "SubscriptionValidation")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"[{"eventType":"Microsoft.EventGrid.SubscriptionValidationEvent","data":{"validationCode":"512d38b6-1234"}}]"#,
                ))?,
        )
        .await?;
    assert_eq!(aeg_resp.status(), StatusCode::OK);
    assert_eq!(
        aeg_resp
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        aeg_resp
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        read_json(aeg_resp).await?,
        json!({ "validationResponse": "512d38b6-1234" })
    );

    // 3b. Slack url_verification
    let slack_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/trigger/sec-wf-wh")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"type":"url_verification","challenge":"3eZbrw1aB"}"#,
                ))?,
        )
        .await?;
    assert_eq!(slack_resp.status(), StatusCode::OK);
    assert_eq!(
        read_json(slack_resp).await?,
        json!({ "challenge": "3eZbrw1aB" })
    );

    // 3c. Microsoft Graph ?validationToken=...
    let graph_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/trigger/sec-wf-wh?validationToken=Validation%3A%20OK")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(graph_resp.status(), StatusCode::OK);
    let graph_text =
        String::from_utf8(graph_resp.into_body().collect().await?.to_bytes().to_vec())?;
    assert_eq!(graph_text, "Validation: OK");

    // 3d. Okta GET x-okta-verification-challenge
    let okta_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/workflow/trigger/sec-wf-wh")
                .header("x-okta-verification-challenge", "6NWv4uK3PE5")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(okta_resp.status(), StatusCode::OK);
    assert_eq!(
        read_json(okta_resp).await?,
        json!({ "verification": "6NWv4uK3PE5" })
    );

    // 3e. CloudEvents OPTIONS WebHook-Request-Origin
    let ce_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/workflow/trigger/sec-wf-wh")
                .header("WebHook-Request-Origin", "eventgrid.azure.net")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(ce_resp.status(), StatusCode::OK);
    assert_eq!(
        ce_resp
            .headers()
            .get("webhook-allowed-origin")
            .and_then(|v| v.to_str().ok()),
        Some("eventgrid.azure.net")
    );
    assert_eq!(
        ce_resp
            .headers()
            .get("webhook-allowed-rate")
            .and_then(|v| v.to_str().ok()),
        Some("*")
    );

    // None of the 5 verification handshakes enqueued a workflow run!
    assert!(queue.queued_jobs().is_empty());

    Ok(())
}

#[tokio::test]
async fn huntress_hmac_incoming_email_and_basemodel_fanout_and_private_record_refusal(
) -> Result<(), Box<dyn std::error::Error>> {
    let (state, store, queue, models) = setup_state();
    let app = build_router(Arc::clone(&state));

    // 1. Huntress signed webhook (both /workflow/huntress/{k} and legacy /api/huntress/webhook/{k})
    let raw_key = [9u8; 32];
    let whsec = format!("whsec_{}", STANDARD.encode(raw_key));
    let mut h_wf = make_wf("wf-h", "huntress-incident-report");
    h_wf.webhook_signing_secret = Some(whsec.clone());
    store.upsert_workflow(h_wf);

    let now_ts = Utc::now().timestamp();
    let raw_payload = br#"{"event_type":"incident_report.created","id":101}"#;
    let mut msg = format!("msg_abc.{now_ts}.").into_bytes();
    msg.extend_from_slice(raw_payload);
    let mut mac = Hmac::<Sha256>::new_from_slice(&raw_key)?;
    mac.update(&msg);
    let sig_hdr = format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes()));

    // Bad signature rejected with 401
    let bad_h = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/huntress/sec-wf-h")
                .header(header::CONTENT_TYPE, "application/json")
                .header("svix-id", "msg_abc")
                .header("svix-timestamp", now_ts.to_string())
                .header("svix-signature", "v1,AAAA")
                .body(Body::from(raw_payload.as_slice()))?,
        )
        .await?;
    assert_eq!(bad_h.status(), StatusCode::UNAUTHORIZED);

    // Valid Svix HMAC accepted on primary route
    let ok_h = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/huntress/sec-wf-h")
                .header(header::CONTENT_TYPE, "application/json")
                .header("svix-id", "msg_abc")
                .header("svix-timestamp", now_ts.to_string())
                .header("svix-signature", sig_hdr.clone())
                .body(Body::from(raw_payload.as_slice()))?,
        )
        .await?;
    assert_eq!(ok_h.status(), StatusCode::OK);
    assert_eq!(queue.queued_jobs().len(), 1);
    let _ = queue.pop_front();

    // Duplicate svix-id on legacy `/api/huntress/webhook/{k}` returns 200 duplicate without re-queueing!
    let dup_h = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/huntress/webhook/sec-wf-h")
                .header(header::CONTENT_TYPE, "application/json")
                .header("svix-id", "msg_abc")
                .header("svix-timestamp", now_ts.to_string())
                .header("svix-signature", sig_hdr)
                .body(Body::from(raw_payload.as_slice()))?,
        )
        .await?;
    assert_eq!(dup_h.status(), StatusCode::OK);
    assert_eq!(read_json(dup_h).await?["duplicate"], json!(true));
    assert!(queue.queued_jobs().is_empty());

    // A bare sha256=<hex> signature (no id, no timestamp) is no Standard Webhooks
    // signature, which is all Node's Huntress handler takes.
    let mut h_sha = make_wf("wf-h-sha", "huntress-incident-report");
    h_sha.webhook_signing_secret = Some("plain-hmac-secret".to_string());
    store.upsert_workflow(h_sha);
    let sha_sig = sign_oneuptime_webhook("plain-hmac-secret", raw_payload);
    let ok_sha = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/huntress/webhook/sec-wf-h-sha")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-huntress-signature", sha_sig)
                .body(Body::from(raw_payload.as_slice()))?,
        )
        .await?;
    assert_eq!(ok_sha.status(), StatusCode::UNAUTHORIZED);
    assert!(queue.queued_jobs().is_empty());

    // 2. POST /workflow/incoming-email/deliver [ClusterKey] masks bearer key in payload!
    let mut mail = make_wf("wf-mail", "incoming-email");
    mail.incoming_email_secret_key = Some("0e3f6a2c-1b2d-4c5e-8f90-a1b2c3d4e5f6".to_string());
    store.upsert_workflow(mail);
    let email_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/incoming-email/deliver")
                .header(CLUSTER_KEY_HEADER, encoded_ck()?)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"secretKey":"0e3f6a2c-1b2d-4c5e-8f90-a1b2c3d4e5f6","email":{"to":"workflow-0e3f6a2c-1b2d-4c5e-8f90-a1b2c3d4e5f6@in.oneuptime.com","subject":"Disk Full"}}"#,
                ))?,
        )
        .await?;
    assert_eq!(email_resp.status(), StatusCode::OK);
    let mail_job = queue.pop_front().ok_or("missing email job")?;
    assert!(!js_json::stringify(&mail_job.request.data)
        .contains("0e3f6a2c-1b2d-4c5e-8f90-a1b2c3d4e5f6"));
    assert!(mail_job.request.data["to"]
        .as_str()
        .is_some_and(|s| s.contains("[REDACTED]")));

    // 3. POST /workflow/model/{projectId}/{modelId}/{type} [ClusterKey]:
    //    - fans out to `on-create-or-update`
    //    - filters `on-update` by `listen-on` columns & custom fields
    //    - REFUSES private incidents, alerts, and episodes!
    store.upsert_workflow(make_wf("wf-inc-create", "incident-on-create"));
    let mut cou_wf = make_wf("wf-inc-cou", "incident-on-create-or-update");
    cou_wf.trigger_arguments.insert(
        "listen-on".to_string(),
        json!({ "title": true, "customFields.Region": true }),
    );
    store.upsert_workflow(cou_wf);

    // 3a. Private incident flag refused with 403!
    let priv_flag = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/model/proj-1/incident/on-create")
                .header(CLUSTER_KEY_HEADER, encoded_ck()?)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"data":{"_id":"i-1","isPrivate":true}}"#))?,
        )
        .await?;
    assert_eq!(priv_flag.status(), StatusCode::FORBIDDEN);
    assert!(queue.queued_jobs().is_empty());

    // 3b. Private alert stored in DB refused with 403!
    models.seed_record("Alert", "proj-1", "a-priv", Map::new(), true);
    let priv_alert = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/model/proj-1/alert/on-update")
                .header(CLUSTER_KEY_HEADER, encoded_ck()?)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"data":{"_id":"a-priv"}}"#))?,
        )
        .await?;
    assert_eq!(priv_alert.status(), StatusCode::FORBIDDEN);

    // 3c. Public incident create fans out to BOTH `incident-on-create` AND `incident-on-create-or-update`!
    let pub_create = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/model/proj-1/incident/on-create")
                .header(CLUSTER_KEY_HEADER, encoded_ck()?)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"data":{"_id":"i-pub","title":"DB down"}}"#))?,
        )
        .await?;
    assert_eq!(pub_create.status(), StatusCode::OK);
    // Node answers Triggered before it starts the runs, so it says nothing of them.
    assert_eq!(
        read_json(pub_create).await?,
        json!({ "status": "Triggered" })
    );
    assert_eq!(queue.queued_jobs().len(), 2);
    let j1 = queue.pop_front().ok_or("j1")?;
    let j2 = queue.pop_front().ok_or("j2")?;
    let cou_job = if j1.request.workflow_id == "wf-inc-cou" {
        j1
    } else {
        j2
    };
    assert_eq!(cou_job.request.data["what-happened"], json!("created"));

    // 3d. Update to unwatched column is skipped by `listen-on`, update to watched custom field triggers!
    let unwatched_upd = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/model/proj-1/incident/on-update")
                .header(CLUSTER_KEY_HEADER, encoded_ck()?)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"data":{"_id":"i-pub","miscData":{"updatedFields":{"description":"x"}}}}"#,
                ))?,
        )
        .await?;
    assert_eq!(
        read_json(unwatched_upd).await?["status"],
        json!("Triggered")
    );
    assert!(queue.queued_jobs().is_empty());

    let watched_cf_upd = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/model/proj-1/incident/on-update")
                .header(CLUSTER_KEY_HEADER, encoded_ck()?)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"data":{"_id":"i-pub","miscData":{"updatedFields":{"customFields":{"Region":"us-east"}},"updatedCustomFields":["Region"]}}}"#,
                ))?,
        )
        .await?;
    assert_eq!(
        read_json(watched_cf_upd).await?["status"],
        json!("Triggered")
    );
    assert_eq!(queue.queued_jobs().len(), 1);
    let cf_job = queue.pop_front().ok_or("cf_job")?;
    assert_eq!(cf_job.request.data["what-happened"], json!("updated"));

    Ok(())
}

// One email sent to a workflow, to a monitor and to another workflow starts a run with every value
// the trigger promises and with nobody's address. Later steps read the values by their names, also
// in a run somebody starts by hand with the few they typed in. The trigger reads the addresses
// again, as Node's does, and a masked one is no address beside a real one.
#[tokio::test]
async fn a_run_started_by_an_email_has_every_value_and_nobodys_address(
) -> Result<(), Box<dyn std::error::Error>> {
    let (state, store, queue, _models) = setup_state();
    let own = "11111111-2222-3333-4444-aaaaaaaaaaaa";
    let monitor = "22222222-3333-4444-5555-bbbbbbbbbbbb";
    let other = "33333333-4444-5555-6666-cccccccccccc";
    let to = |name: &str, key: &str| format!("{name}-{key}@in.example.com");

    let node = |id: &str, component_id: &str, arguments: Value| WorkflowNode {
        id: id.to_string(),
        component_id: component_id.to_string(),
        is_trigger: component_id == "incoming-email",
        arguments: arguments.as_object().cloned().unwrap_or_default(),
        title: None,
    };
    let value = |name: &str| format!("{{{{local.components.mail.returnValues.{name}}}}}");
    let line = format!(
        "{} wrote {}: {} ({})",
        value("from"),
        value("subject"),
        value("html-body"),
        value("cc"),
    );
    let mut workflow = make_wf("wf-email", "incoming-email");
    workflow.incoming_email_secret_key = Some(own.to_string());
    workflow.graph = WorkflowGraph {
        nodes: vec![
            node("mail", "incoming-email", json!({})),
            node("log", "log", json!({ "value": line })),
        ],
        edges: vec![WorkflowEdge {
            source_node_id: "mail".to_string(),
            source_port_id: "out".to_string(),
            target_node_id: "log".to_string(),
        }],
    };
    store.upsert_workflow(workflow);

    let delivery = json!({
        "secretKey": own,
        "email": {
            "from": "alerts@vendor.example",
            "to": [to("workflow", own), to("monitor", monitor)],
            "cc": [to("workflow", other), "ops@acme.example"],
            "subject": "Disk space low",
            "body": format!("Sent to {}.", to("Monitor", monitor)),
            "htmlBody": "<p>Only 4% left.</p>",
            "headers": {
                "Message-ID": "<abc@vendor.example>",
                "Received": format!("by mx.example.com for <{}>", to("workflow", own).to_uppercase()),
                format!("X-Sent-{own}"): "1",
            },
            "attachments": [{ "filename": "graph.png", "contentType": "image/png", "size": 2048 }],
            "receivedAt": "2026-10-01T08:30:00.000Z",
        }
    });
    let answer = build_router(state)
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/workflow/incoming-email/deliver")
                .header(CLUSTER_KEY_HEADER, encoded_ck()?)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(delivery.to_string()))?,
        )
        .await?;
    assert_eq!(read_json(answer).await?, json!({ "status": "Scheduled" }));
    let job = queue.pop_front().ok_or("no run was started")?;
    assert_eq!(
        job.request.data,
        json!({
            "from": "alerts@vendor.example",
            "to": "workflow-[REDACTED]@in.example.com, monitor-[REDACTED]@in.example.com",
            "cc": "workflow-[REDACTED]@in.example.com, ops@acme.example",
            "subject": "Disk space low",
            "body": "Sent to Monitor-[REDACTED]@in.example.com.",
            "html-body": "<p>Only 4% left.</p>",
            "headers": {
                "message-id": "<abc@vendor.example>",
                "received": "by mx.example.com for <WORKFLOW-[REDACTED]@IN.EXAMPLE.COM>",
                "x-sent-[REDACTED]": "1",
            },
            "attachments": [{ "filename": "graph.png", "contentType": "image/png", "size": 2048 }],
            "received-at": "2026-10-01T08:30:00.000Z",
        })
    );

    let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    // Somebody who tries the workflow out types a few of the values, into a run of its own.
    let by_hand = ExecuteWorkflowRequest {
        workflow_log_id: None,
        data: json!({ "from": "Vendor <Alerts@Vendor.example>", "subject": 42 }).into(),
        ..job.request.clone()
    };
    for (request, logged) in [
        (
            job.request,
            "alerts@vendor.example wrote Disk space low: <p>Only 4% left.</p> (ops@acme.example)",
        ),
        (by_hand, "alerts@vendor.example wrote 42:  ()"),
    ] {
        let run = engine.execute(request).await?;
        assert_eq!(run.workflow_status, WorkflowStatus::Success, "{}", run.logs);
        assert!(run.logs.contains(logged), "{}", run.logs);
    }
    Ok(())
}
