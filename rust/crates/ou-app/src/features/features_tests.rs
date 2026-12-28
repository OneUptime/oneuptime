use super::runbook_and_jobs::AiBackedRunbookStepExecutor;
use super::*;
use crate::test_server::TestServer;
use axum::body::Body;
use axum::http::StatusCode;
use http_body_util::BodyExt;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::memory::{InMemoryAiStore, InMemoryProject};
use ou_ai::store::LlmProviderRecord;
use ou_ai::usage::AiUsage;
use ou_ai::{AiService, LlmType, ProjectLlm};
use ou_db_ch::{ClickHouseClient, WalConfig};
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::policy_runs::run_message::{RunMessageConfig, RunMessageRefresher};
use ou_domain_platform::security_data_arrivals::SecurityDataArrivals;
use ou_notifications::smpp_session::active_session_count;
use ou_notifications::smpp_snpp::{decode_smpp_pdu, SmppCommandId, SMPP_HEADER_LENGTH};
use ou_notifications::voice_sms::{
    AlternativeProviderConfig, AlternativeTelephonyDispatcher, TelephonyProviderKind,
};
use ou_runbook::{AiStepExecutionContext, RunbookStep, WorkerStepExecutor};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use sqlx::postgres::PgPoolOptions;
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
        "type": "Kubernetes",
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
            "includePreviousStepContext": true,
            "includeTriggerContext": true,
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

/// An LLM provider that keeps what it is sent.
#[derive(Debug, Default)]
struct KeepingProvider(parking_lot::Mutex<Vec<ou_ai::LLMCompletionRequest>>);

#[async_trait::async_trait]
impl ou_ai::LlmCompletionBackend for KeepingProvider {
    async fn complete(
        &self,
        request: &ou_ai::LLMCompletionRequest,
    ) -> Result<ou_ai::LLMCompletionResponse, ou_ai::LlmError> {
        self.0.lock().push(request.clone());
        Ok(ou_ai::LLMCompletionResponse {
            content: "The pod ran out of memory.".to_string(),
            tool_calls: None,
            stop_reason: Some(ou_ai::llm::StopReason::Stop),
            usage: None,
            model_name: None,
            reasoning: None,
        })
    }
}

/// As its Test and Ask AI are (#18803).
#[tokio::test]
async fn a_runbooks_ai_step_is_sent_with_every_setting_of_the_projects_provider(
) -> Result<(), Box<dyn std::error::Error>> {
    let project_id = uuid::Uuid::new_v4();
    let settings = serde_json::json!({
        "temperature": 0.9,
        "chat_template_kwargs": {"enable_thinking": false},
        "route": "eu-west"
    });
    let store = Arc::new(InMemoryAiStore::new());
    store.put_project(project_id, InMemoryProject::default());
    store.put_provider(LlmProviderRecord {
        id: uuid::Uuid::new_v4(),
        project_id: Some(project_id),
        llm_type: Some("OpenAI".to_string()),
        model_name: Some("gpt-test".to_string()),
        additional_params: Some(settings.clone()),
        is_default: true,
        ..LlmProviderRecord::default()
    });
    let provider = Arc::new(KeepingProvider::default());
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    let ai = AiService::new(
        store.clone(),
        store.clone(),
        store,
        usage,
        billing,
        provider.clone(),
    );

    let step: RunbookStep = serde_json::from_value(serde_json::json!({
        "id": "ai-1",
        "type": "AI",
        "title": "Diagnose crash",
        "order": 1,
        "payload": {"prompt": "Explain why the pod crashed.", "maxTokens": 1024, "temperature": 0.1}
    }))?;
    let context = AiStepExecutionContext {
        project_id,
        runbook_id: uuid::Uuid::new_v4(),
        execution_id: uuid::Uuid::new_v4(),
        runbook_name: "Triage CrashLoop",
        incident_id: None,
        alert_id: None,
        scheduled_maintenance_id: None,
        triggered_by_user_id: None,
        previous_steps: &[],
    };
    let result = AiBackedRunbookStepExecutor::new(Arc::new(ai))
        .execute_ai_step_with_context(&context, &step, &serde_json::Map::new())
        .await;
    assert!(result.success, "{result:?}");

    let sent = provider.0.lock().clone();
    assert_eq!(sent.len(), 1);
    let body = ou_ai::build_provider_request_body(
        &sent[0],
        "gpt-test",
        &ou_ai::RequestAdaptation::for_model(LlmType::OpenAI, "gpt-test"),
    );
    for (name, value) in settings.as_object().into_iter().flatten() {
        assert_eq!(body.get(name), Some(value), "{name} of {body}");
    }
    Ok(())
}

#[tokio::test]
async fn swappable_router_finds_a_route_with_a_slash_and_leaves_a_docs_folder_its_own(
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
        .route("/docs/{lang}", get(|| async { "docs" }))
        .route(
            "/docs/static/{*path}",
            get(|uri: Uri| async move { uri.to_string() }),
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

    // A page of the docs is found with a slash too, and a folder of their files keeps it.
    for (uri, answer) in [
        ("/docs/en/", "docs"),
        ("/docs/en/?q=1", "docs"),
        ("/docs/static/guide/", "/docs/static/guide/"),
        ("/docs/static/guide/?v=1", "/docs/static/guide/?v=1"),
        ("/docs/static/guide", "/docs/static/guide"),
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty())?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        let body = response.into_body().collect().await?.to_bytes();
        assert_eq!(String::from_utf8_lossy(&body), answer, "{uri}");
    }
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

/// #17211: the rows of monitors' logs and metrics are written behind the checks, so what waits as
/// the server stops has to be written before it does.
#[tokio::test]
async fn what_is_written_behind_is_written_before_the_server_stops(
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    crate::test_logged();
    let (_postgres, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["MonitorLogV4"]).await?);
    let url = ou_testkit::or_skip!(ou_testkit::service_url("OU_TEST_VALKEY_URL")?);
    let valkey = Arc::new(ou_cache::ValkeyCacheBackend::connect(&url).await?);
    let arrivals = SecurityDataArrivals::new(Arc::clone(&valkey));
    let handles = |clickhouse: &ClickHouseClient| {
        let mut handles = BackgroundHandles::default();
        handles.written_behind = Some(WrittenBehind {
            clickhouse: clickhouse.clone(),
            metrics: None,
            arrivals: Some(arrivals.clone()),
            postgres: pool.clone(),
        });
        handles
    };
    let row = serde_json::to_vec(&json!({ "projectId": "p", "monitorId": "m", "logBody": "{}" }))?;
    let clickhouse = clickhouse.writing_behind();
    clickhouse
        .insert_behind("MonitorLogV4", row.clone())
        .await?;
    // The projects security data arrived for are written a second later, or now (#17337).
    let began = chrono::Utc::now().timestamp_millis();
    let project = uuid::Uuid::new_v4().to_string();
    let log = json!({ "projectId": project }).to_string();
    arrivals.note("LogItemV3", log.as_bytes());
    drain_handles(&Mutex::new(handles(&clickhouse)), Duration::from_secs(30)).await;
    let (key, kept) = ("security-data-arrivals:LogItemV3", Duration::from_secs(600));
    let noted = valkey.latest_of(key, &[project], began, kept).await?;
    assert!(noted.first().is_some_and(|at| *at >= began), "{noted:?}");
    let rows = clickhouse
        .execute("SELECT count() FROM MonitorLogV4 WHERE monitorId = 'm'")
        .await?;
    assert_eq!(rows.trim(), "1");
    assert_eq!(clickhouse.bytes_behind(), 0);

    // A ClickHouse that takes connections and never answers does not keep the server from
    // stopping. Its rows are not lost (#17336): there is time to queue them, even when a job
    // that waits for ClickHouse too uses up all the rest.
    let hangs = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", hangs.local_addr()?);
    let client = ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new(url))?.writing_behind();
    client.insert_behind("MonitorLogV4", row).await?;
    let mut handles = handles(&client);
    handles.worker_driver = Some(tokio::spawn(std::future::pending()));
    let started = std::time::Instant::now();
    drain_handles(&Mutex::new(handles), Duration::from_secs(20)).await;
    assert!(started.elapsed() < Duration::from_secs(25));
    assert_eq!(client.bytes_behind(), 0);
    let queued: Vec<String> = sqlx::query_scalar(r#"SELECT "payload"->>'jobName' FROM ou_jobs"#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(queued, ["Telemetry:WriteRowsOfStoppedServer"]);
    Ok(())
}

/// #18654: telemetry that a server leaves in its log as it stops waits to be stored, and the
/// servers that go on know of it.
#[tokio::test]
async fn a_server_that_stops_tells_what_it_leaves_in_its_log(
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    crate::test_logged();
    let (_postgres, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let dir = tempfile::tempdir()?;
    let config = WalBatcherConfig::new(WalConfig::new(dir.path()));
    let writer = Arc::new(WalBatchWriter::open(config)?);
    let rows = vec![("LogItemV3".to_string(), b"{}\n".to_vec(), 1)];
    writer.commit_request_batches(rows).await?;
    let mut handles = BackgroundHandles::default();
    handles.log_telling = Some(Telling::of_log(pool.clone(), writer, false));
    drain_handles(&Mutex::new(handles), Duration::from_secs(30)).await;
    let told = r#"SELECT count(*) FROM "ou_waiting_telemetry" WHERE "kind" = 'telemetry'"#;
    let told: i64 = sqlx::query_scalar(told).fetch_one(&pool).await?;
    assert_eq!(told, 1);
    Ok(())
}

/// #17340: people are paged behind the requests and the jobs, so a server that stops waits for
/// what is still on its way, for as long as it may.
#[tokio::test]
async fn a_stop_waits_for_the_pages_on_their_way(
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    crate::test_logged();
    // A database that takes connections and never answers: whoever asks it gives up at last.
    let hangs = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let database = format!("postgres://oneuptime@{}/oneuptimedb", hangs.local_addr()?);
    let run_messages = |gives_up_after: Duration| -> Result<RunMessageRefresher, sqlx::Error> {
        let pool = PgPoolOptions::new()
            .acquire_timeout(gives_up_after)
            .connect_lazy(&database)?;
        let config = RunMessageConfig {
            messaging: Some(Arc::new(
                ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging,
            )),
            ..RunMessageConfig::default()
        };
        Ok(RunMessageRefresher::new(pool, config))
    };
    run_messages(Duration::from_millis(300))?.refresh(uuid::Uuid::new_v4());
    assert_eq!(on_their_way::left(), 1);
    drain_handles(&Mutex::default(), Duration::from_secs(30)).await;
    assert_eq!(on_their_way::left(), 0);

    run_messages(Duration::from_secs(60))?.refresh(uuid::Uuid::new_v4());
    let started = std::time::Instant::now();
    drain_handles(&Mutex::default(), Duration::from_millis(200)).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(on_their_way::left(), 1);
    Ok(())
}

/// A model on the installation's own network (Ollama at a private address, the set-up the docs
/// describe) answers a self-hosted server as installed. `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`
/// keeps a project's own provider out of the private network, as OneUptime Cloud does; a global
/// provider is the operator's and reaches it everywhere (`LLMService`'s egress guard).
#[tokio::test]
async fn a_model_at_a_private_address_answers_where_the_installation_lets_it(
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let Some(server) = TestServer::start(&[]).await? else {
        return Ok(());
    };
    let project = uuid::Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'Acme', 'acme-llm', TRUE)"#,
    )
    .bind(project)
    .execute(&server.pool)
    .await?;
    let use_a_provider = async |is_global: bool| {
        sqlx::query(r#"DELETE FROM "LlmProvider""#)
            .execute(&server.pool)
            .await?;
        // Nothing is at this address: a call let through finds nobody there.
        sqlx::query(
            r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType",
                   "baseUrl", "modelName", "isDefault", "isGlobalLlm")
               VALUES (gen_random_uuid(), 1, $1, 'Ollama', 'ollama-1', 'Ollama',
                   'http://10.255.255.1:11434', 'llama3', $2, $3)"#,
        )
        .bind((!is_global).then_some(project))
        .bind(!is_global)
        .bind(is_global)
        .execute(&server.pool)
        .await
    };
    let answer = async |settings: &[(&str, &str)]| {
        let mut env = server.env.clone();
        for (name, value) in settings {
            env.set(*name, *value);
        }
        let ai = super::ai_and_analytics::build_ai_core(WiringParts {
            env: &env,
            ..server.parts()
        });
        let mut request = ou_ai::service::AiLogRequest::new(
            project,
            "Workflow AI",
            vec![ou_ai::llm::LLMMessage::user("ping")],
        );
        request.request_timeout_in_ms = Some(300);
        request.request_retries = Some(0);
        match ai.ai_service.execute_with_logging(request).await {
            Ok(answer) => answer.content,
            Err(error) => error.to_string(),
        }
    };
    const REFUSED: &str = "Ollama API request failed: the LLM provider base URL points to an address OneUptime is not allowed to connect to.";
    let blocking = [("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true")];
    let cloud = [("BILLING_ENABLED", "true")];

    use_a_provider(false).await?;
    let let_through = answer(&[]).await;
    assert!(
        let_through.starts_with("Ollama API request failed: ") && let_through != REFUSED,
        "{let_through}"
    );
    assert_eq!(answer(&blocking).await, REFUSED);
    assert_eq!(answer(&cloud).await, REFUSED);

    use_a_provider(true).await?;
    for settings in [&[][..], &blocking[..], &cloud[..]] {
        let answer = answer(settings).await;
        assert!(
            answer.starts_with("Ollama API request failed: ") && answer != REFUSED,
            "{settings:?}: {answer}"
        );
    }
    Ok(())
}

/// Regression for #21812: `Builder::not_sold` marks edition-absent features (such as AI credit
/// billing on Community Edition without `BILLING_ENABLED`) as optional so startup logs them at
/// debug level and does not count them as "not yet" routers.
#[test]
fn not_sold_routers_are_marked_optional_and_excluded_from_missing_count() {
    let mut builder = Builder::default();
    builder.not_sold(
        Some(FeatureSet::BaseApi),
        "AI credits charged to a payment method",
        "AI credits are not sold here",
    );
    let (_, mounts) = builder.finish();
    assert_eq!(mounts.not_mounted.len(), 1);
    assert!(mounts.not_mounted[0].is_optional);
    let missing = mounts
        .not_mounted
        .iter()
        .filter(|entry| !entry.is_optional)
        .count();
    assert_eq!(missing, 0);
}
