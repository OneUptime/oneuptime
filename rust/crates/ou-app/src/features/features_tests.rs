use super::runbook_and_jobs::AiBackedRunbookStepExecutor;
use super::*;
use axum::body::Body;
use axum::http::StatusCode;
use http_body_util::BodyExt;
use ou_ai::ProjectLlm;
use ou_notifications::smpp_session::active_session_count;
use ou_notifications::smpp_snpp::{decode_smpp_pdu, SmppCommandId, SMPP_HEADER_LENGTH};
use ou_notifications::voice_sms::{
    AlternativeProviderConfig, AlternativeTelephonyDispatcher, TelephonyProviderKind,
};
use ou_runbook::{AiStepExecutionContext, RunbookStep, WorkerStepExecutor};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn drain_background_tasks_awaits_workers_then_flushes_otlp() {
    let routes = Routes::default();
    let order = Arc::new(AtomicUsize::new(0));
    let worker_done = Arc::new(AtomicBool::new(false));
    let otlp_flushed = Arc::new(AtomicBool::new(false));

    let order_w = Arc::clone(&order);
    let worker_done_w = Arc::clone(&worker_done);
    let worker_handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        worker_done_w.store(true, Ordering::SeqCst);
        let _ = order_w.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst);
        Ok(WorkerRunReport {
            jobs_taken: 3,
            runs_queued: 1,
            ..WorkerRunReport::default()
        })
    });

    let (otlp_tx, mut otlp_rx) = watch::channel(false);
    let order_o = Arc::clone(&order);
    let otlp_flushed_o = Arc::clone(&otlp_flushed);
    let otlp_handle = tokio::spawn(async move {
        while !*otlp_rx.borrow() {
            if otlp_rx.changed().await.is_err() {
                break;
            }
        }
        // OTLP flush is signaled only after worker driver finished draining.
        assert_eq!(order_o.load(Ordering::SeqCst), 1);
        tokio::time::sleep(Duration::from_millis(20)).await;
        otlp_flushed_o.store(true, Ordering::SeqCst);
    });

    {
        let mut bg = routes.background.lock().await;
        bg.worker_driver = Some(worker_handle);
        bg.otlp_shutdown = Some(otlp_tx);
        bg.otlp_tasks = vec![otlp_handle];
    }

    let report = routes.drain_background_tasks(Duration::from_secs(2)).await;
    assert!(worker_done.load(Ordering::SeqCst));
    assert!(otlp_flushed.load(Ordering::SeqCst));
    assert_eq!(
        report,
        BackgroundDrainReport {
            workers_awaited: true,
            workers_finished: true,
            workers_unfinished: Vec::new(),
            otlp_awaited: true,
            otlp_finished: true,
        }
    );

    // Second drain is a fast no-op.
    assert_eq!(
        routes.drain_background_tasks(Duration::from_secs(1)).await,
        BackgroundDrainReport::default()
    );
}

#[tokio::test]
async fn drain_background_tasks_aborts_hung_worker_and_still_flushes_otlp() {
    let routes = Routes::default();
    let otlp_flushed = Arc::new(AtomicBool::new(false));

    let hung_worker = tokio::spawn(async move {
        std::future::pending::<()>().await;
        Ok(WorkerRunReport::default())
    });

    let (otlp_tx, mut otlp_rx) = watch::channel(false);
    let otlp_flushed_o = Arc::clone(&otlp_flushed);
    let otlp_handle = tokio::spawn(async move {
        let _ = otlp_rx.wait_for(|v| *v).await;
        otlp_flushed_o.store(true, Ordering::SeqCst);
    });

    {
        let mut bg = routes.background.lock().await;
        bg.worker_driver = Some(hung_worker);
        bg.otlp_shutdown = Some(otlp_tx);
        bg.otlp_tasks = vec![otlp_handle];
    }

    let report = routes
        .drain_background_tasks(Duration::from_millis(160))
        .await;
    assert!(otlp_flushed.load(Ordering::SeqCst));
    assert!(report.workers_awaited);
    assert!(!report.workers_finished);
    assert!(report.otlp_awaited);
    assert!(report.otlp_finished);
}

/// As the server stops, every SMPP session it kept bound unbinds from its SMSC (Node's
/// `SmppConnectionPool.closeAll` at `ShutdownPriority.DataStores`).
#[tokio::test]
async fn drain_background_tasks_unbinds_every_smpp_session(
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    fn frame(command_id: u32, sequence: u32, body: &[u8]) -> Vec<u8> {
        let length = u32::try_from(SMPP_HEADER_LENGTH + body.len()).unwrap_or(u32::MAX);
        let mut out = length.to_be_bytes().to_vec();
        out.extend_from_slice(&command_id.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&sequence.to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    // An SMSC that binds the transceiver and notes the unbind it is sent.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let unbound = Arc::new(AtomicBool::new(false));
    let noted = Arc::clone(&unbound);
    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        loop {
            let mut header = [0u8; SMPP_HEADER_LENGTH];
            if stream.read_exact(&mut header).await.is_err() {
                return;
            }
            let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
            let mut full = header.to_vec();
            full.resize(length.max(SMPP_HEADER_LENGTH), 0);
            if stream
                .read_exact(&mut full[SMPP_HEADER_LENGTH..])
                .await
                .is_err()
            {
                return;
            }
            let Ok(pdu) = decode_smpp_pdu(&full) else {
                return;
            };
            let answer = frame(pdu.command_id | 0x8000_0000, pdu.sequence_number, b"\0");
            if pdu.command_id == SmppCommandId::Unbind as u32 {
                noted.store(true, Ordering::SeqCst);
                let _ = stream.write_all(&answer).await;
                return;
            }
            if stream.write_all(&answer).await.is_err() {
                return;
            }
        }
    });
    // A text the server sends over SMPP keeps the account's session bound.
    let dispatcher =
        AlternativeTelephonyDispatcher::new().with_ssrf_policy(ou_http_kit::SsrfPolicy {
            allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1")
                .into_iter()
                .collect(),
            ..ou_http_kit::SsrfPolicy::default()
        });
    let smpp = AlternativeProviderConfig {
        kind: TelephonyProviderKind::Smpp,
        base_url: format!("smpp://127.0.0.1:{port}"),
        api_key: "esme-drain".to_owned(),
        api_secret: Some("secret".to_owned()),
        from: "OneUptime".to_owned(),
        ..AlternativeProviderConfig::default()
    };
    dispatcher
        .dispatch(&smpp, "+15552223333", "Checkout API is down", false)
        .await?;
    assert_eq!(active_session_count(), 1);

    Routes::default()
        .drain_background_tasks(Duration::from_secs(2))
        .await;
    assert!(
        unbound.load(Ordering::SeqCst),
        "the SMSC was sent no unbind"
    );
    assert_eq!(active_session_count(), 0);
    Ok(())
}

#[tokio::test]
async fn swappable_router_switches_from_fallback_to_active(
) -> Result<(), Box<dyn std::error::Error>> {
    let fallback = Router::new().route(
        "/probe",
        get(|| async { (StatusCode::SERVICE_UNAVAILABLE, "booting") }),
    );
    let active_app = Router::new().route("/probe", get(|| async { (StatusCode::OK, "ready") }));
    let (tx, rx) = watch::channel(None);
    let router = swappable_router(fallback, rx);

    let before = router
        .clone()
        .oneshot(Request::builder().uri("/probe").body(Body::empty())?)
        .await?;
    assert_eq!(before.status(), StatusCode::SERVICE_UNAVAILABLE);
    let before_body = before.into_body().collect().await?.to_bytes();
    assert_eq!(&before_body[..], b"booting");

    tx.send_replace(Some(active_app));

    let after = router
        .oneshot(Request::builder().uri("/probe").body(Body::empty())?)
        .await?;
    assert_eq!(after.status(), StatusCode::OK);
    let after_body = after.into_body().collect().await?.to_bytes();
    assert_eq!(&after_body[..], b"ready");
    Ok(())
}

#[derive(Debug)]
struct FakeProjectLlm {
    seen: std::sync::Mutex<Vec<ou_ai::service::AiLogRequest>>,
    reply: Result<String, ou_db_pg::DbError>,
}

#[async_trait::async_trait]
impl ou_ai::ProjectLlm for FakeProjectLlm {
    async fn assert_project_ai_enabled(
        &self,
        _project_id: uuid::Uuid,
    ) -> Result<(), ou_db_pg::DbError> {
        Ok(())
    }

    async fn execute_with_logging(
        &self,
        request: ou_ai::service::AiLogRequest,
    ) -> Result<ou_ai::service::AiLogResponse, ou_db_pg::DbError> {
        if let Ok(mut guard) = self.seen.lock() {
            guard.push(request.clone());
        }
        match &self.reply {
            Ok(text) => Ok(ou_ai::service::AiLogResponse {
                content: text.clone(),
                tool_calls: None,
                stop_reason: Some(ou_ai::llm::StopReason::Stop),
                reasoning: None,
                llm_log_id: uuid::Uuid::new_v4(),
                llm_log: {
                    let mut log = ou_ai::store::LlmLogRecord::new(
                        request.project_id,
                        ou_ai::store::LlmLogStatus::Success,
                    );
                    log.model_name = Some("gpt-5".to_string());
                    log.feature = Some(request.feature);
                    log.total_tokens = 42;
                    log.completion_tokens = 22;
                    log.incident_id = request.incident_id;
                    log.alert_id = request.alert_id;
                    log.scheduled_maintenance_id = request.scheduled_maintenance_id;
                    log.user_id = request.user_id;
                    log.ai_run_id = request.ai_run_id;
                    log.request_started_at = Some(chrono::Utc::now());
                    log.request_completed_at = Some(chrono::Utc::now());
                    log
                },
            }),
            Err(err) => Err(ou_db_pg::DbError::BadData(err.to_string())),
        }
    }
}

#[tokio::test]
async fn ai_backed_runbook_step_executor_calls_real_project_llm_instead_of_echoing(
) -> Result<(), Box<dyn std::error::Error>> {
    let fake = Arc::new(FakeProjectLlm {
        seen: std::sync::Mutex::new(Vec::new()),
        reply: Ok("Root cause: pod OOMKilled on node-3. Increase memory limit.".to_string()),
    });
    let exec = AiBackedRunbookStepExecutor::new(fake.clone());
    let project_id = uuid::Uuid::new_v4();
    let incident_id = uuid::Uuid::new_v4();
    let prev_step: RunbookStep = serde_json::from_value(serde_json::json!({
        "id": "step-1",
        "title": "Inspect pod logs",
        "type": "Kubectl",
        "order": 1,
        "script": "kubectl logs deploy/api"
    }))?;
    let prev = vec![ou_runbook::RunbookStepExecutionState {
        step: prev_step,
        status: ou_runbook::RunbookStepExecutionStatus::Completed,
        runner_job_id: None,
        output: Some("kubectl logs: OOMKilled exit 137".to_string()),
        structured_output: None,
        error_message: None,
        exit_code: Some(0),
        note: None,
        started_at: None,
        completed_at: None,
        approved_at: None,
        approved_by_user_id: None,
        completed_by_user_id: None,
    }];
    let ctx = AiStepExecutionContext {
        project_id,
        runbook_id: uuid::Uuid::new_v4(),
        execution_id: uuid::Uuid::new_v4(),
        runbook_name: "Triage CrashLoop",
        incident_id: Some(incident_id),
        alert_id: None,
        scheduled_maintenance_id: None,
        triggered_by_user_id: None,
        previous_steps: &prev,
    };
    let step: RunbookStep = serde_json::from_value(serde_json::json!({
        "id": "ai-1",
        "type": "AI",
        "title": "Diagnose crash",
        "order": 2,
        "payload": {
            "prompt": "Explain why the pod crashed.",
            "maxTokens": 1024,
            "temperature": 0.1
        }
    }))?;
    let mut inputs = serde_json::Map::new();
    inputs.insert("cluster".to_string(), serde_json::json!("prod-us-east"));

    let res = exec
        .execute_ai_step_with_context(&ctx, &step, &inputs)
        .await;
    assert!(res.success, "expected success: {res:?}");
    assert_eq!(
        res.output,
        "Root cause: pod OOMKilled on node-3. Increase memory limit."
    );
    assert!(res.error_message.is_none());

    {
        let seen = fake.seen.lock().map_err(|_| "lock poisoned")?;
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].project_id, project_id);
        assert_eq!(seen[0].incident_id, Some(incident_id));
        assert_eq!(seen[0].feature, "Runbook AI Step");
        assert_eq!(seen[0].max_tokens, Some(1024));
        let user_msg = seen[0].messages.get(1).ok_or("user message")?;
        assert!(user_msg.content.contains("OOMKilled exit 137"));
        assert!(user_msg.content.contains("prod-us-east"));
        assert!(user_msg.content.contains("<untrusted_context"));
    }

    // Propagates LLM provider error cleanly instead of falsely succeeding.
    let failing = AiBackedRunbookStepExecutor::new(Arc::new(FakeProjectLlm {
        seen: std::sync::Mutex::new(Vec::new()),
        reply: Err(ou_db_pg::DbError::BadData(
            "No LLM provider configured for this project.".to_string(),
        )),
    }));
    let err_res = failing
        .execute_ai_step_with_context(&ctx, &step, &inputs)
        .await;
    assert!(!err_res.success);
    assert!(err_res
        .error_message
        .as_deref()
        .is_some_and(|m| m.contains("No LLM provider configured")));
    Ok(())
}

#[tokio::test]
async fn swappable_router_trims_trailing_slash_for_sentry_while_preserving_docs_redirects(
) -> Result<(), Box<dyn std::error::Error>> {
    let inner = Router::new()
        .route(
            "/sentry/api/{id}/envelope",
            axum::routing::post(
                |axum::extract::Path(id): axum::extract::Path<String>| async move {
                    (axum::http::StatusCode::OK, format!("envelope:{id}"))
                },
            ),
        )
        .route(
            "/docs/en/intro/",
            get(|| async { axum::http::StatusCode::MOVED_PERMANENTLY }),
        );
    let (_tx, rx) = watch::channel(Some(inner));
    let app = swappable_router(Router::new(), rx);

    // Sentry SDK trailing slash with query string matches `/sentry/api/{id}/envelope`.
    let sentry_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/sentry/api/42/envelope/?sentry_key=abc")
                .body(axum::body::Body::empty())?,
        )
        .await?;
    assert_eq!(sentry_resp.status(), axum::http::StatusCode::OK);
    let bytes = http_body_util::BodyExt::collect(sentry_resp.into_body())
        .await?
        .to_bytes();
    assert_eq!(&bytes[..], b"envelope:42");

    // Docs trailing slash stays intact so its canonical 301 handler fires.
    let docs_resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/docs/en/intro/")
                .body(axum::body::Body::empty())?,
        )
        .await?;
    assert_eq!(
        docs_resp.status(),
        axum::http::StatusCode::MOVED_PERMANENTLY
    );
    Ok(())
}

#[tokio::test]
async fn drain_handles_and_routes_handle_worker_and_otlp_success_errors_and_timeouts() {
    crate::test_logged();
    let routes = Routes::default();
    assert!(routes.otlp_service().is_none());
    assert!(routes.mqtt_broker().is_none());
    assert!(routes.mounts().is_none());
    assert!(routes
        .mounted_within(Duration::from_millis(15))
        .await
        .is_none());

    // 1. Worker succeeds + OTLP task completes cleanly
    let bg_ok = Arc::new(Mutex::new(BackgroundHandles::default()));
    {
        let (tx, mut rx) = watch::channel(false);
        let mut guard = bg_ok.lock().await;
        guard.worker_driver = Some(tokio::spawn(async {
            Ok(ou_workers::WorkerRunReport {
                jobs_taken: 3,
                runs_queued: 1,
                unfinished: Vec::new(),
                queues: Vec::new(),
            })
        }));
        guard.otlp_shutdown = Some(tx);
        guard.otlp_tasks.push(tokio::spawn(async move {
            let _ = rx.changed().await;
        }));
    }
    let rep_ok = drain_handles(&bg_ok, Duration::from_secs(2)).await;
    assert!(rep_ok.workers_awaited && rep_ok.workers_finished);
    assert!(rep_ok.otlp_awaited && rep_ok.otlp_finished);

    // 2. Worker returns Err
    let bg_err = Arc::new(Mutex::new(BackgroundHandles::default()));
    bg_err.lock().await.worker_driver = Some(tokio::spawn(async {
        Err(ou_workers::WorkerError::Queue("boom".into()))
    }));
    let rep_err = drain_handles(&bg_err, Duration::from_secs(2)).await;
    assert!(rep_err.workers_awaited && rep_err.workers_finished);

    // 3. Worker and OTLP exceed short drain budget -> aborted cleanly
    let bg_timeout = Arc::new(Mutex::new(BackgroundHandles::default()));
    {
        let (tx, _rx) = watch::channel(false);
        let mut guard = bg_timeout.lock().await;
        guard.worker_driver = Some(tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            Ok(ou_workers::WorkerRunReport {
                jobs_taken: 0,
                runs_queued: 0,
                unfinished: Vec::new(),
                queues: Vec::new(),
            })
        }));
        guard.otlp_shutdown = Some(tx);
        guard.otlp_tasks.push(tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(10)).await;
        }));
    }
    let rep_to = drain_handles(&bg_timeout, Duration::from_millis(40)).await;
    assert!(rep_to.workers_awaited && !rep_to.workers_finished);
    assert!(rep_to.otlp_awaited && !rep_to.otlp_finished);
}

#[tokio::test]
async fn shared_ai_service_builder_honors_block_private_addresses_and_wires_billing_parts(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let env_allow = EnvSource::from_pairs([
        ("DATABASE_HOST", "127.0.0.1"),
        ("DATABASE_PORT", "55433"),
        ("DATABASE_USERNAME", "postgres"),
        ("DATABASE_PASSWORD", "postgres"),
        ("DATABASE_NAME", "postgres"),
        ("CLICKHOUSE_HOST", "127.0.0.1"),
        ("CLICKHOUSE_PORT", "58123"),
        ("CLICKHOUSE_USER", "default"),
        ("CLICKHOUSE_PASSWORD", "password"),
        ("BLOB_STORE_BACKEND", "memory"),
        ("BILLING_ENABLED", "false"),
        ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ("HOST", "ops.acme.example"),
        ("HTTP_PROTOCOL", "https"),
        (
            "NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE",
            "https://hooks.slack.example/services/T0/B0/X",
        ),
    ]);
    let env_block = EnvSource::from_pairs([
        ("BILLING_ENABLED", "false"),
        ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true"),
    ]);
    let env_cloud = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
    ]);

    assert!(!code_hosts_block_private_addresses(
        &env_allow,
        &mut Vec::new()
    ));
    assert!(code_hosts_block_private_addresses(
        &env_block,
        &mut Vec::new()
    ));
    assert!(code_hosts_block_private_addresses(
        &env_cloud,
        &mut Vec::new()
    ));

    let ds = Datastores {
        postgres: pool.clone(),
        postgres_waiters: ou_db_pg::PgPoolWaiters::new(),
        postgres_tls: crate::datastores::PostgresTlsInfo::default(),
        read_replica: None,
        clickhouse: crate::datastores::clickhouse_client(
            &ou_config::DatastoreConfig::from_env(&env_allow).clickhouse,
        )?,
        cache: None,
        blob: ou_blob::BlobStore::from_config(&ou_blob::BlobBackendConfig::Memory)?,
        local_cache: Arc::new(ou_cache::LocalCacheBackend::new(64)),
    };
    let database = AppDatabase::new(&env_allow, &ds)?;
    let app_cfg = AppConfig::from_env(&env_allow, None, None)?;

    // Build shared AI parts (used by both worker jobs and PgWorkflowAiBackend, A5-T8-05)
    // and verify configured dashboard URL & billing wiring.
    let parts = super::runbook_and_jobs::ai_parts_from_components(
        &ds, &database, &app_cfg, &env_allow, None,
    );
    assert_eq!(parts.dashboard_url, "https://ops.acme.example/dashboard");

    // Seed a project with a private-network (RFC1918) OpenAI-compatible provider URL:
    // - With `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true`, the LLM client refuses SSRF before
    //   dialing ("Private IP" / "blocked" / "not allowed").
    // - With `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false` & `BILLING_ENABLED=false`, SSRF guard
    //   allows RFC1918 addresses (A5-T8-04).
    let project_id = uuid::Uuid::new_v4();
    let provider_id = uuid::Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'PrivateLlmProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("priv-llm-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (
               "_id", "version", "projectId", "name", "slug", "llmType", "baseUrl", "modelName",
               "isDefault", "isGlobalLlm"
           ) VALUES ($1, 1, $2, 'Local Ollama', $3, 'Ollama', 'http://10.255.255.1:11434', 'llama3', TRUE, FALSE)"#,
    )
    .bind(provider_id)
    .bind(project_id)
    .bind(format!("ollama-{provider_id}"))
    .execute(&pool)
    .await?;

    let mut env_blocked_full = env_allow.clone();
    env_blocked_full.set("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true");
    let blocked_svc =
        build_ai_service_from_components(&ds, &database, &app_cfg, &env_blocked_full, None);
    let mut req = ou_ai::service::AiLogRequest::new(
        project_id,
        "Workflow AI",
        vec![ou_ai::llm::LLMMessage::user("ping")],
    );
    req.request_timeout_in_ms = Some(500);
    req.request_retries = Some(0);
    let blocked_err = blocked_svc
        .execute_with_logging(req.clone())
        .await
        .err()
        .ok_or("expected SSRF block when DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true")?
        .to_string();
    assert!(
        blocked_err.to_ascii_lowercase().contains("private")
            || blocked_err.to_ascii_lowercase().contains("blocked")
            || blocked_err.to_ascii_lowercase().contains("not allowed"),
        "expected SSRF private-address refusal, got: {blocked_err}"
    );

    let allowed_svc = build_ai_service_from_components(&ds, &database, &app_cfg, &env_allow, None);
    let allowed_err = allowed_svc
        .execute_with_logging(req)
        .await
        .err()
        .ok_or("expected network timeout/error on unroutable 10.255.255.1")?
        .to_string();
    assert!(
        !allowed_err.to_ascii_lowercase().contains("private")
            && !allowed_err.to_ascii_lowercase().contains("blocked"),
        "private RFC1918 address should bypass SSRF check when DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false, got: {allowed_err}"
    );
    Ok(())
}
