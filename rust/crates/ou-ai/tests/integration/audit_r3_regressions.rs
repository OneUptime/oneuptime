//! Regression tests for Audit Round 3 Track 5 (#16577..#16584).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::Utc;
use ou_ai::ask_ai::tools::offered_tool_names;
use ou_ai::investigation_engine::INVESTIGATION_PERSONA;
use ou_ai::llm::{
    build_llm_ssrf_policy_for_deployment, DnsLookup, LLMClient, LLMCompletionRequest,
    LLMCompletionResponse, LLMMessage, LLMProviderConfig, LlmError, LlmType, StopReason,
};
use ou_ai::pipelines::{build_app_pipelines_router, AiState};
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::memory::{InMemoryAiStore, InMemoryProject};
use ou_ai::store::{LlmLogRecord, LlmLogStatus, LlmProviderRecord, PgAiPipelinesStore};
use ou_ai::toolbox::{HttpClickHouseQueryClient, PgClickHouseToolExecutor, ToolCallerContext};
use ou_ai::{
    AIBillingService, AlwaysSucceedCharger, ClickHouseQueryClient, InMemoryAiPipelinesStore,
    LlmCompletionBackend, ObservabilityToolExecutor, ProjectBillingState,
};
use ou_base_api::auth::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission, UserType,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::shared_reads::install;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct FixedDns {
    ips: Vec<IpAddr>,
}

#[async_trait]
impl DnsLookup for FixedDns {
    async fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, LlmError> {
        Ok(self.ips.clone())
    }
}

#[derive(Debug)]
struct CountingOkLlm {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmCompletionBackend for CountingOkLlm {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(LLMCompletionResponse {
            content: "OK".to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage: None,
            model_name: Some("llama3".to_string()),
            reasoning: None,
        })
    }
}

#[tokio::test]
async fn r3_t5_01_self_hosted_allows_private_project_llm_while_blocking_loopback_and_imds(
) -> TestResult {
    // 1. Policy matrix: allow_private_networks = is_global_provider || !block_private_addresses
    let self_hosted_project = build_llm_ssrf_policy_for_deployment(false, false, Vec::new());
    let saas_project = build_llm_ssrf_policy_for_deployment(false, true, Vec::new());
    let saas_global = build_llm_ssrf_policy_for_deployment(true, true, Vec::new());

    let rfc1918 = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5));
    let rfc1918_192 = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 25));
    assert!(self_hosted_project
        .validate_url_and_ips("http://ollama.internal:11434/api/chat", &[rfc1918])
        .is_ok());
    assert!(self_hosted_project
        .validate_url_and_ips("http://vllm.lan:8000/v1/chat/completions", &[rfc1918_192])
        .is_ok());
    assert!(saas_project
        .validate_url_and_ips("http://ollama.internal:11434/api/chat", &[rfc1918])
        .is_err());
    assert!(saas_global
        .validate_url_and_ips(
            "http://vllm.cluster.local:8000/v1/chat/completions",
            &[rfc1918]
        )
        .is_ok());

    // Loopback, link-local/IMDS, and forbidden metadata hostnames stay blocked everywhere.
    for forbidden in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        "fe80::1".parse()?,
        "fd00:ec2::254".parse()?,
    ] {
        assert!(self_hosted_project
            .validate_url_and_ips("http://ollama.example:11434/api/chat", &[forbidden])
            .is_err());
        assert!(saas_global
            .validate_url_and_ips("http://ollama.example:11434/api/chat", &[forbidden])
            .is_err());
    }
    assert!(self_hosted_project
        .validate_url_and_ips("http://metadata.google.internal/", &[rfc1918])
        .is_err());

    // 2. LLMClient::with_block_private_addresses(false) vs (true) on complete() and /models fetch
    let mk_ollama_req = |is_global: bool| LLMCompletionRequest {
        messages: vec![LLMMessage::user("hi")],
        temperature: None,
        max_tokens: None,
        additional_params: None,
        tools: None,
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::Ollama,
            api_key: None,
            base_url: Some("http://ollama.lan:11434".to_string()),
            model_name: Some("llama3".to_string()),
            is_global_provider: is_global,
            azure_api_version: None,
            request_timeout_in_seconds: Some(1),
        },
        request_timeout_in_ms: Some(150),
        request_retries: Some(0),
        protect_request_parameters: false,
        include_provider_error_details: true,
        prompt_cache_key: None,
    };

    // Blocked on SaaS (block_private_addresses = true) for project provider -> SsrfBlocked
    let saas_client = LLMClient::new()
        .with_block_private_addresses(true)
        .with_dns(Arc::new(FixedDns { ips: vec![rfc1918] }));
    let saas_err = saas_client
        .complete(&mk_ollama_req(false))
        .await
        .err()
        .ok_or("expected SSRF refusal on SaaS for project private IP")?;
    assert!(
        matches!(saas_err, LlmError::SsrfBlocked(_)),
        "expected SsrfBlocked, got {saas_err:?}"
    );

    // Self-hosted (block_private_addresses = false) STILL blocks 127.0.0.1 and 169.254.169.254
    for blocked_ip in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
    ] {
        let client = LLMClient::new()
            .with_block_private_addresses(false)
            .with_dns(Arc::new(FixedDns {
                ips: vec![blocked_ip],
            }));
        let err = client
            .complete(&mk_ollama_req(false))
            .await
            .err()
            .ok_or("expected SSRF refusal on loopback/IMDS")?;
        assert!(
            matches!(err, LlmError::SsrfBlocked(_)),
            "expected SsrfBlocked on {blocked_ip}, got {err:?}"
        );
    }

    // Blank-model OpenAI-compatible provider also checks SSRF on /v1/models fetch:
    let blank_model_req = LLMCompletionRequest {
        messages: vec![LLMMessage::user("hi")],
        temperature: None,
        max_tokens: None,
        additional_params: None,
        tools: None,
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::OpenAICompatible,
            api_key: Some("sk-local".to_string()),
            base_url: Some("http://vllm.lan:8000/v1".to_string()),
            model_name: None,
            is_global_provider: false,
            azure_api_version: None,
            request_timeout_in_seconds: Some(1),
        },
        request_timeout_in_ms: Some(150),
        request_retries: Some(0),
        protect_request_parameters: false,
        include_provider_error_details: true,
        prompt_cache_key: None,
    };
    let blank_saas_err = saas_client
        .complete(&blank_model_req)
        .await
        .err()
        .ok_or("expected SSRF refusal on SaaS /v1/models")?;
    assert!(matches!(blank_saas_err, LlmError::SsrfBlocked(_)));

    // 3. HTTP route POST /llm-provider/test: self-hosted vs SaaS private IP & loopback/IMDS
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let project_provider_id = Uuid::new_v4();
    let global_provider_id = Uuid::new_v4();

    let store = Arc::new(InMemoryAiStore::new());
    store.put_project(project_id, InMemoryProject::default());
    store.put_provider(LlmProviderRecord {
        id: project_provider_id,
        project_id: Some(project_id),
        name: Some("Self-hosted Ollama".to_string()),
        description: None,
        llm_type: Some("Ollama".to_string()),
        api_key: None,
        base_url: Some("http://ollama.lan:11434".to_string()),
        model_name: Some("llama3".to_string()),
        fast_model_name: None,
        is_global_llm: false,
        is_default: true,
        cost_per_million_tokens_in_usd_cents: None,
        fast_model_cost_per_million_tokens_in_usd_cents: None,
        request_timeout_in_seconds: None,
        additional_params: None,
    });
    store.put_provider(LlmProviderRecord {
        id: global_provider_id,
        project_id: None,
        name: Some("Global vLLM".to_string()),
        description: None,
        llm_type: Some("Ollama".to_string()),
        api_key: None,
        base_url: Some("http://vllm.cluster.local:8000".to_string()),
        model_name: Some("qwen2.5".to_string()),
        fast_model_name: None,
        is_global_llm: true,
        is_default: false,
        cost_per_million_tokens_in_usd_cents: None,
        fast_model_cost_per_million_tokens_in_usd_cents: None,
        request_timeout_in_seconds: None,
        additional_params: None,
    });

    let auth = Arc::new(InMemoryAuthResolver::new("r3-t5-01-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let user_token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let admin_token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: true,
        exp: None,
    })?;

    let default_cfg = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("k".to_string()),
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: true,
        azure_api_version: None,
        request_timeout_in_seconds: None,
    };

    let run_test_route = |block_private: bool,
                          resolved_ip: IpAddr,
                          provider_id: Uuid,
                          token: String,
                          with_tenant: bool| {
        let store = Arc::clone(&store);
        let auth = Arc::clone(&auth);
        let default_cfg = default_cfg.clone();
        async move {
            let calls = Arc::new(AtomicUsize::new(0));
            let billing = Arc::new(AIBillingService::new(
                Arc::new(LocalCacheBackend::new(64)),
                Arc::new(AlwaysSucceedCharger),
            ));
            let state = Arc::new(
                AiState::with_pipeline_store(
                    default_cfg.clone(),
                    billing,
                    Arc::new(CountingOkLlm {
                        calls: Arc::clone(&calls),
                    }),
                    Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
                        &default_cfg,
                    )),
                )
                .with_auth_resolver(auth as Arc<dyn AuthResolver>)
                .with_llm_provider_store(store)
                .with_dns_lookup(Arc::new(FixedDns {
                    ips: vec![resolved_ip],
                }))
                .with_block_private_addresses(block_private),
            );
            let router = build_app_pipelines_router(state);
            let mut req_builder = Request::builder()
                .method(Method::POST)
                .uri("/api/llm-provider/test")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"));
            if with_tenant {
                req_builder = req_builder.header("tenantid", project_id.to_string());
            }
            let req = req_builder.body(Body::from(
                json!({ "llmProviderId": provider_id.to_string() }).to_string(),
            ))?;
            let resp = router.oneshot(req).await?;
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await?;
            let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<(StatusCode, Value, usize), Box<dyn std::error::Error>>((
                status,
                parsed,
                calls.load(Ordering::SeqCst),
            ))
        }
    };

    // 3a. Self-hosted (block_private = false): project Ollama on 10.0.0.5 passes SSRF & invokes backend
    let (st, _body, calls) = run_test_route(
        false,
        rfc1918,
        project_provider_id,
        user_token.clone(),
        true,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(
        calls > 0,
        "self-hosted project provider on RFC1918 must pass SSRF guard"
    );

    // 3b. Self-hosted (block_private = false): loopback & IMDS still blocked before backend
    for bad_ip in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
    ] {
        let (_st, body, calls) =
            run_test_route(false, bad_ip, project_provider_id, user_token.clone(), true).await?;
        assert_eq!(
            calls, 0,
            "loopback/IMDS {bad_ip} must be blocked before LLM call"
        );
        assert!(
            body.get("message")
                .and_then(Value::as_str)
                .is_some_and(|m| !m.is_empty()),
            "expected SSRF error body for {bad_ip}, got {body}"
        );
    }

    // 3c. SaaS (block_private = true): project Ollama on 10.0.0.5 is blocked before backend
    let (_st, _body, calls) =
        run_test_route(true, rfc1918, project_provider_id, user_token.clone(), true).await?;
    assert_eq!(calls, 0, "SaaS mode must block project provider on RFC1918");

    // 3d. SaaS (block_private = true): master-admin global provider on 10.0.0.5 is allowed
    let (st, _body, calls) =
        run_test_route(true, rfc1918, global_provider_id, admin_token, false).await?;
    assert_eq!(st, StatusCode::OK);
    assert!(
        calls > 0,
        "global provider on RFC1918 must remain allowed even when block_private=true"
    );

    Ok(())
}

#[tokio::test]
async fn r3_t5_02_investigation_evidence_enforces_clickhouse_telemetry_rbac() -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, clickhouse) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3", "ChangeEventV1"]).await?
    );
    install();
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let rum_app_id = Uuid::new_v4();
    let change_id = Uuid::new_v4();
    let rum_user_id = Uuid::new_v4();
    let mon_user_id = Uuid::new_v4();
    let owner_user_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId", "enableAi")
           VALUES ($1, 1, 'R3T502', $2, 'enterprise', TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("r3t502-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber"
           ) VALUES ($1, 1, $2, 'Slow checkout', 'slow-checkout', $3, $4, 1)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier")
           VALUES ($1, 1, $2, 'Storefront', 'storefront', 'storefront-app')"#,
    )
    .bind(rum_app_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "triggeredByIncidentId"
           ) VALUES ($1, 1, $2, 'Investigation', 'Completed', $3)"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;

    for (seq, citation, tool, args) in [
        (
            1i32,
            "C1",
            "query_rum_web_vitals",
            json!({ "rumApplicationId": rum_app_id.to_string() }),
        ),
        (2i32, "C2", "recent_changes", json!({})),
        (
            3i32,
            "C3",
            "get_change_details",
            json!({ "changeId": change_id.to_string() }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIRunEvent" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "aiRunId",
                   "sequence", "eventType", "toolName", "citationId", "toolArguments", "resultSummary"
               ) VALUES ($1, $2, $2, 1, $3, $4, $5, 'ToolCallCompleted', $6, $7, $8, $9)"#,
        )
        .bind(Uuid::new_v4())
        .bind(now)
        .bind(project_id)
        .bind(run_id)
        .bind(seq)
        .bind(tool)
        .bind(citation)
        .bind(args)
        .bind(json!({"rowCount": 1}))
        .execute(&pool)
        .await?;
    }

    let seen_at = now - chrono::Duration::minutes(10);
    let of_the_project = |more: Value| -> Result<String, String> {
        let mut row = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "time": seen_at.format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
            "attributes": {},
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": seen_at.format("%Y-%m-%d %H:%M:%S").to_string(),
        });
        let more = more.as_object().cloned().unwrap_or_default();
        row.as_object_mut().ok_or("a row")?.extend(more);
        Ok(row.to_string())
    };
    let vital = of_the_project(json!({
        "name": "web_vital.lcp",
        "metricPointType": "Gauge",
        "primaryEntityId": rum_app_id.to_string(),
        "primaryEntityType": "RumApplication",
        "timeUnixNano": seen_at.timestamp_nanos_opt().unwrap_or_default(),
        "value": 1850.0,
    }))?;
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", vital.as_bytes())
        .await?;
    let release = of_the_project(json!({
        "_id": change_id.to_string(),
        "eventType": "deployment",
        "title": "Secret deploy",
    }))?;
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1", release.as_bytes())
        .await?;

    // Verify offered_tool_names: RUM reader blocked on MetricItemV3 is NOT offered query_rum_web_vitals
    let mut rum_only_props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(rum_user_id.to_string()),
        ..InteractionProps::default()
    };
    rum_only_props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectIncident"),
                UserPermission::allow("ReadRumApplication"),
                UserPermission {
                    permission: "ReadTelemetryServiceMetrics".to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: true,
                    scope: None,
                    team_id: None,
                    team_name: None,
                },
            ],
            is_sso_sign_in_awaited: false,
        },
    );
    let offered_rum = offered_tool_names(&rum_only_props, true);
    assert!(
        !offered_rum.contains(&"query_rum_web_vitals".to_string()),
        "user blocked on MetricItemV3 must not be offered query_rum_web_vitals"
    );

    let auth = Arc::new(InMemoryAuthResolver::new("r3-t5-02-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_tenant_permissions(
        rum_user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectIncident"),
                UserPermission::allow("ReadRumApplication"),
                UserPermission {
                    permission: "ReadTelemetryServiceMetrics".to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: true,
                    scope: None,
                    team_id: None,
                    team_name: None,
                },
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    auth.set_user_tenant_permissions(
        mon_user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectIncident"),
                UserPermission::allow("ReadProjectMonitor"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    auth.set_user_tenant_permissions(
        owner_user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let default_cfg = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("k".to_string()),
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: true,
        azure_api_version: None,
        request_timeout_in_seconds: None,
    };
    let billing = Arc::new(AIBillingService::new(
        Arc::new(LocalCacheBackend::new(64)),
        Arc::new(AlwaysSucceedCharger),
    ));
    let pg_store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&db),
    ));
    let state = Arc::new(
        AiState::with_pipeline_store(
            default_cfg,
            billing,
            Arc::new(CountingOkLlm {
                calls: Arc::new(AtomicUsize::new(0)),
            }),
            pg_store,
        )
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_clickhouse_client(Arc::new(HttpClickHouseQueryClient::new(
            ch_db.server().base_url.clone(),
            ch_db.server().username.clone(),
            ch_db.server().password.clone(),
            ch_db.database(),
        )?)),
    );
    let router = build_app_pipelines_router(state);

    let call_evidence = |uid: Uuid, citation: &'static str| {
        let auth = Arc::clone(&auth);
        let router = router.clone();
        async move {
            let tok = auth.sign_user_jwt(&UserSessionClaims {
                user_id: uid.to_string(),
                session_id: None,
                is_master_admin: false,
                exp: None,
            })?;
            let req = Request::builder()
                .method(Method::POST)
                .uri("/api/ai-investigation/evidence")
                .header("content-type", "application/json")
                .header("tenantid", project_id.to_string())
                .header("authorization", format!("Bearer {tok}"))
                .body(Body::from(
                    json!({
                        "subjectType": "incident",
                        "subjectId": incident_id.to_string(),
                        "investigationRunId": run_id.to_string(),
                        "citationId": citation
                    })
                    .to_string(),
                ))?;
            let resp = router.oneshot(req).await?;
            let st = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await?;
            let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<(StatusCode, Value), Box<dyn std::error::Error>>((st, body))
        }
    };

    let refusal = |body: &Value| body["message"].as_str().unwrap_or_default().to_owned();
    let text = |body: &Value| body["text"].as_str().unwrap_or_default().to_owned();

    // 1. Who reads the application but is blocked from its metrics is told nothing of them.
    let (status, body) = call_evidence(rum_user_id, "C1").await?;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(refusal(&body).contains("Permission denied"), "{body}");

    // 2. Who reads monitors, and no change event, gets the list without the deploys, and is told
    //    so; and the details of none.
    let (status, body) = call_evidence(mon_user_id, "C2").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let changes = text(&body);
    assert!(!changes.contains("Secret deploy"), "{changes}");
    assert!(
        changes.contains("Not read, so not in this list: deploys and other change events"),
        "{changes}"
    );
    let (status, body) = call_evidence(mon_user_id, "C3").await?;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(refusal(&body).contains("Permission denied"), "{body}");

    // 3. The owner reads all three, the vitals as a table.
    let (status, body) = call_evidence(owner_user_id, "C1").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let vital = &body["widget"]["data"]["rows"][0];
    assert_eq!(vital["vital"], json!("lcp"), "{body}");
    assert_eq!(vital["average"].as_f64(), Some(1850.0), "{body}");
    for (citation, words) in [("C2", "Secret deploy"), ("C3", "title=Secret deploy")] {
        let (status, body) = call_evidence(owner_user_id, citation).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(text(&body).contains(words), "{words}: {body}");
    }

    Ok(())
}

#[tokio::test]
async fn r3_t5_03_auto_remediation_approve_and_dismiss_allow_runbook_member_and_reject_viewer(
) -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    let sug_approve_id = Uuid::new_v4();
    let sug_dismiss_rb_id = Uuid::new_v4();
    let sug_dismiss_exec_id = Uuid::new_v4();
    let sug_viewer_id = Uuid::new_v4();
    let rb_member_id = Uuid::new_v4();
    let exec_user_id = Uuid::new_v4();
    let rb_only_id = Uuid::new_v4();
    let blocked_exec_id = Uuid::new_v4();
    let viewer_user_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId", "enableAi")
           VALUES ($1, 1, 'R3T503', $2, 'enterprise', TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("r3t503-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber"
           ) VALUES ($1, 1, $2, 'Queue backed up', 'queue-backed-up', $3, $4, 1)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
           VALUES ($1, 1, $2, 'Restart workers', 'restart-workers', TRUE,
                   '[{"id":"step-1","title":"Restart workers","type":"Note"}]'::jsonb)"#,
    )
    .bind(runbook_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    for sug_id in [
        sug_approve_id,
        sug_dismiss_rb_id,
        sug_dismiss_exec_id,
        sug_viewer_id,
    ] {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "incidentId", "runbookId",
                   "runbookNameSnapshot", "status", "suggestionType", "executionMode"
               ) VALUES ($1, 1, $2, $3, $4, 'Restart workers', 'Suggested', 'Runbook', 'Suggest')"#,
        )
        .bind(sug_id)
        .bind(project_id)
        .bind(incident_id)
        .bind(runbook_id)
        .execute(&pool)
        .await?;
    }

    let auth = Arc::new(InMemoryAuthResolver::new("r3-t5-03-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    // User 1: ProjectMember + RunbookMember + block on EditIncident (would fail coarse
    // AI_PIPELINE_WRITE_PERMISSIONS before #16579, must succeed via Person::assert_may_decide!)
    auth.set_user_tenant_permissions(
        rb_member_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::allow("RunbookMember"),
                UserPermission {
                    permission: "EditIncident".to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: true,
                    scope: None,
                    team_id: None,
                    team_name: None,
                },
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    // User 2: ProjectMember + CreateRunbookExecution + block on EditRunbook (also failed coarse
    // AI_PIPELINE_WRITE_PERMISSIONS before #16579, must succeed via Person::assert_may_decide!)
    auth.set_user_tenant_permissions(
        exec_user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::allow("CreateRunbookExecution"),
                UserPermission {
                    permission: "EditRunbook".to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: true,
                    scope: None,
                    team_id: None,
                    team_name: None,
                },
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    // User 3: RunbookMember only (cannot read AutoRemediationSuggestion -> opaque 404 via Person,
    // not coarse 403)
    auth.set_user_tenant_permissions(
        rb_only_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("RunbookMember")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    // User 4: ProjectMember with block on CreateRunbookExecution -> 422 from Person::assert_may_decide
    auth.set_user_tenant_permissions(
        blocked_exec_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectMember"),
                UserPermission {
                    permission: "CreateRunbookExecution".to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: true,
                    scope: None,
                    team_id: None,
                    team_name: None,
                },
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    // User 5: Viewer only -> rejected (404 opaque from Person::assert_may_decide)
    auth.set_user_tenant_permissions(
        viewer_user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("Viewer")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let default_cfg = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("k".to_string()),
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: true,
        azure_api_version: None,
        request_timeout_in_seconds: None,
    };
    let billing = Arc::new(AIBillingService::new(
        Arc::new(LocalCacheBackend::new(64)),
        Arc::new(AlwaysSucceedCharger),
    ));
    billing.upsert_project(ProjectBillingState::enabled(project_id.to_string(), 10_000));
    for (uid, email) in [
        (rb_member_id, "rb-member@example.com"),
        (exec_user_id, "rb-exec@example.com"),
        (rb_only_id, "rb-only@example.com"),
        (blocked_exec_id, "rb-blocked@example.com"),
        (viewer_user_id, "rb-viewer@example.com"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ($1, 1, $2, 'Test User', $3)"#,
        )
        .bind(uid)
        .bind(format!("{}-{}", uid.simple(), email))
        .bind(format!("user-{}", uid.simple()))
        .execute(&pool)
        .await?;
    }
    let pg_store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&db),
    ));
    let state = Arc::new(
        AiState::with_pipeline_store(
            default_cfg,
            billing,
            Arc::new(CountingOkLlm {
                calls: Arc::new(AtomicUsize::new(0)),
            }),
            pg_store,
        )
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>),
    );
    let router = build_app_pipelines_router(state);

    let post_action = |uid: Uuid, path: &'static str, sug_id: Uuid| {
        let auth = Arc::clone(&auth);
        let router = router.clone();
        async move {
            let tok = auth.sign_user_jwt(&UserSessionClaims {
                user_id: uid.to_string(),
                session_id: None,
                is_master_admin: false,
                exp: None,
            })?;
            let req = Request::builder()
                .method(Method::POST)
                .uri(path)
                .header("content-type", "application/json")
                .header("tenantid", project_id.to_string())
                .header("authorization", format!("Bearer {tok}"))
                .body(Body::from(
                    json!({ "suggestionId": sug_id.to_string() }).to_string(),
                ))?;
            let resp = router.oneshot(req).await?;
            let st = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await?;
            let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<(StatusCode, Value), Box<dyn std::error::Error>>((st, body))
        }
    };

    // 1. ProjectMember + RunbookMember (even with EditIncident blocked!) can approve & dismiss!
    let (st_app, body_app) = post_action(
        rb_member_id,
        "/api/auto-remediation/approve",
        sug_approve_id,
    )
    .await?;
    assert_eq!(
        st_app,
        StatusCode::OK,
        "RunbookMember approve failed: {body_app}"
    );
    let (st_dis, body_dis) = post_action(
        rb_member_id,
        "/api/auto-remediation/dismiss",
        sug_dismiss_rb_id,
    )
    .await?;
    assert_eq!(
        st_dis,
        StatusCode::OK,
        "RunbookMember dismiss failed: {body_dis}"
    );

    // 2. ProjectMember + CreateRunbookExecution (even with EditRunbook blocked!) can dismiss!
    let (st_exec, body_exec) = post_action(
        exec_user_id,
        "/api/auto-remediation/dismiss",
        sug_dismiss_exec_id,
    )
    .await?;
    assert_eq!(
        st_exec,
        StatusCode::OK,
        "CreateRunbookExecution dismiss failed: {body_exec}"
    );

    // 3. RunbookMember without AutoRemediationSuggestion read gets opaque 404 (not coarse 403)
    let (st_rb_only, _) =
        post_action(rb_only_id, "/api/auto-remediation/approve", sug_viewer_id).await?;
    assert_eq!(st_rb_only, StatusCode::NOT_FOUND);

    // 4. Viewer and runbook-execution-blocked user are STILL rejected on both approve & dismiss!
    let (st_v_app, _) = post_action(
        viewer_user_id,
        "/api/auto-remediation/approve",
        sug_viewer_id,
    )
    .await?;
    assert!(matches!(
        st_v_app,
        StatusCode::UNPROCESSABLE_ENTITY | StatusCode::NOT_FOUND
    ));
    let (st_v_dis, _) = post_action(
        viewer_user_id,
        "/api/auto-remediation/dismiss",
        sug_viewer_id,
    )
    .await?;
    assert!(matches!(
        st_v_dis,
        StatusCode::UNPROCESSABLE_ENTITY | StatusCode::NOT_FOUND
    ));
    let (st_blk_app, _) = post_action(
        blocked_exec_id,
        "/api/auto-remediation/approve",
        sug_viewer_id,
    )
    .await?;
    assert_eq!(st_blk_app, StatusCode::UNPROCESSABLE_ENTITY);
    let (st_blk_dis, _) = post_action(
        blocked_exec_id,
        "/api/auto-remediation/dismiss",
        sug_viewer_id,
    )
    .await?;
    assert_eq!(st_blk_dis, StatusCode::UNPROCESSABLE_ENTITY);

    let still_suggested: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#)
            .bind(sug_viewer_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(still_suggested, "Suggested");

    Ok(())
}

#[tokio::test]
async fn r3_t5_06_query_network_transceivers_reads_pg_snapshot_and_enforces_rbac() -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let allowed_label = Uuid::new_v4();
    let hidden_label = Uuid::new_v4();
    let dev_allowed = Uuid::new_v4();
    let dev_hidden = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'R3T506', $2)"#,
    )
    .bind(project_id)
    .bind(format!("r3t506-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $3, 'Allowed', $4, '#00ff00'),
                  ($2, 1, $3, 'Hidden', $5, '#ff0000')"#,
    )
    .bind(allowed_label)
    .bind(hidden_label)
    .bind(project_id)
    .bind(format!("al-{}", allowed_label.simple()))
    .bind(format!("hd-{}", hidden_label.simple()))
    .execute(&pool)
    .await?;

    let snapshot = json!([
        {
            "interfaceIndex": 1,
            "interfaceName": "Te1/1/1",
            "interfaceAlias": "Healthy-Link",
            "isPresent": true,
            "vendor": "FS",
            "partNumber": "SFP-10GLR-31",
            "serialNumber": "SN001",
            "health": "healthy",
            "measurements": {
                "rxPower": {
                    "readings": [{ "value": -4.2 }],
                    "thresholds": { "lowAlarm": -16.4, "lowWarning": -14.0, "highWarning": 0.5, "highAlarm": 2.0 }
                }
            },
            "rxPowerHistory": {
                "firstDay": "2026-04-01",
                "dailyAverageDbm": [-3.0, -4.2],
                "lastDaySamples": 5
            }
        },
        {
            "interfaceIndex": 2,
            "interfaceName": "Te1/1/2",
            "interfaceAlias": "Core-Uplink",
            "isPresent": true,
            "vendor": "Cisco",
            "partNumber": "SFP-10G-LR",
            "serialNumber": "SN002",
            "health": "alarm",
            "faults": ["rxLossOfSignal"],
            "measurements": {
                "rxPower": {
                    "readings": [{ "value": -19.8 }],
                    "thresholds": { "lowAlarm": -16.4, "lowWarning": -14.0 }
                }
            },
            "rxPowerHistory": {
                "firstDay": "2026-04-01",
                "dailyAverageDbm": [-3.5, -19.8],
                "lastDaySamples": 2
            }
        }
    ]);
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "transceiverSnapshot")
           VALUES ($1, 1, $3, 'Core Switch 1', $4, 'core1.local', $6),
                  ($2, 1, $3, 'Secret Switch 2', $5, 'secret2.local', $6)"#,
    )
    .bind(dev_allowed)
    .bind(dev_hidden)
    .bind(project_id)
    .bind(format!("sw1-{}", dev_allowed.simple()))
    .bind(format!("sw2-{}", dev_hidden.simple()))
    .bind(&snapshot)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceLabel" ("networkDeviceId", "labelId")
           VALUES ($1, $2), ($3, $4)"#,
    )
    .bind(dev_allowed)
    .bind(allowed_label)
    .bind(dev_hidden)
    .bind(hidden_label)
    .execute(&pool)
    .await?;

    // 1. Offered even when reads_clickhouse = false (transceiverSnapshot lives in PG!)
    let mut viewer_props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        user_type: UserType::User,
        ..InteractionProps::default()
    };
    viewer_props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ReadNetworkDevice".to_string(),
                label_ids: vec![allowed_label.to_string()],
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    let offered_pg_only = offered_tool_names(&viewer_props, false);
    assert!(
        offered_pg_only.contains(&"query_network_transceivers".to_string()),
        "query_network_transceivers must be offered without ClickHouse"
    );

    // 2. Runs cleanly with clickhouse = None, sorts problems first, formats DOM + rxPower trend!
    let exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    )
    .with_viewer_resource_access(Arc::clone(&db), viewer_props);

    let all_out = exec
        .execute_observability_tool(
            &project_id.to_string(),
            "query_network_transceivers",
            json!({ "networkDeviceId": dev_allowed.to_string() })
                .as_object()
                .ok_or("args")?,
        )
        .await?;
    let all_json: Value = serde_json::from_str(&all_out.text)?;
    assert_eq!(all_json["count"], json!(2));
    assert_eq!(all_json["deviceName"], json!("Core Switch 1"));
    // Alarm optic sorted BEFORE healthy optic!
    assert_eq!(all_json["transceivers"][0]["port"], json!("Te1/1/2"));
    assert_eq!(all_json["transceivers"][0]["health"], json!("alarm"));
    assert_eq!(
        all_json["transceivers"][0]["rxPowerDropFromBestDayDb"],
        json!(16.3)
    );
    assert_eq!(all_json["transceivers"][1]["port"], json!("Te1/1/1"));
    assert_eq!(all_json["transceivers"][1]["health"], json!("healthy"));

    // 3. interfaceName matches interfaceAlias case-insensitively, and problemsOnly excludes healthy
    let alias_out = exec
        .execute_observability_tool(
            &project_id.to_string(),
            "query_network_transceivers",
            json!({
                "networkDeviceId": dev_allowed.to_string(),
                "interfaceName": "core-uplink",
                "problemsOnly": true
            })
            .as_object()
            .ok_or("args")?,
        )
        .await?;
    let alias_json: Value = serde_json::from_str(&alias_out.text)?;
    assert_eq!(alias_json["count"], json!(1));
    assert_eq!(alias_json["transceivers"][0]["port"], json!("Te1/1/2"));

    // 4. Label-scoped viewer CANNOT read out-of-scope NetworkDevice!
    let denied = exec
        .execute_observability_tool(
            &project_id.to_string(),
            "query_network_transceivers",
            json!({ "networkDeviceId": dev_hidden.to_string() })
                .as_object()
                .ok_or("args")?,
        )
        .await;
    assert!(denied.is_err(), "out-of-scope NetworkDevice must be denied");

    Ok(())
}

#[tokio::test]
async fn r3_t5_07_profile_tools_hydrate_frameless_samples_from_profile_stack_v1() -> TestResult {
    // 1. INVESTIGATION_PERSONA instructs the autonomous SRE to use all three profiling tools!
    assert!(INVESTIGATION_PERSONA.contains("get_profile_hotspots"));
    assert!(INVESTIGATION_PERSONA.contains("compare_profiles"));
    assert!(INVESTIGATION_PERSONA.contains("get_profile_function"));

    // 2. Live ClickHouse test with frameless ProfileSampleItemV3 rows + ProfileStackV1 lookup!
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, clickhouse) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "ProfileItemV3",
            "ProfileSampleItemV3",
            "ProfileStackV1"
        ])
        .await?
    );
    let project_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let now = Utc::now();
    let retention = (now + chrono::Duration::days(7))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let before_ts = now - chrono::Duration::minutes(90);
    let change_ts = now - chrono::Duration::minutes(60);
    let after_ts = now - chrono::Duration::minutes(15);

    let fmt_ts = |dt: chrono::DateTime<Utc>| dt.format("%Y-%m-%d %H:%M:%S.%f").to_string();
    let to_ns = |dt: chrono::DateTime<Utc>| dt.timestamp_nanos_opt().unwrap_or(0);

    // Seed ProfileStackV1 with two deduplicated stack hashes (leaf -> caller)
    let stacks_ndjson = [
        json!({
            "projectId": project_id.to_string(),
            "stacktraceHash": "hash-fast-v1",
            "stacktrace": [
                "parse_headers@src/http/parser.rs:42",
                "handle_request@src/http/server.rs:108"
            ],
            "retentionDate": retention,
        }),
        json!({
            "projectId": project_id.to_string(),
            "stacktraceHash": "hash-slow-v2",
            "stacktrace": [
                "regex_scan_payload@src/checkout/validator.rs:88",
                "checkout_handler@src/checkout/handler.rs:210"
            ],
            "retentionDate": retention,
        }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    clickhouse
        .insert_json_each_row_bytes("ProfileStackV1", stacks_ndjson.as_bytes())
        .await?;

    // Seed FRAMELESS ProfileSampleItemV3 rows (`stacktrace: []`, `stacktraceHash: ...`)
    let samples_ndjson = [
        // Before window: 80% parse_headers, 20% regex_scan_payload
        json!({
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "profileId": Uuid::new_v4().to_string(),
            "time": fmt_ts(before_ts),
            "timeUnixNano": to_ns(before_ts),
            "profileType": "cpu",
            "stacktrace": [],
            "stacktraceHash": "hash-fast-v1",
            "frameTypes": ["rust", "rust"],
            "value": 800,
            "retentionDate": retention,
        }),
        json!({
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "profileId": Uuid::new_v4().to_string(),
            "time": fmt_ts(before_ts),
            "timeUnixNano": to_ns(before_ts),
            "profileType": "cpu",
            "stacktrace": [],
            "stacktraceHash": "hash-slow-v2",
            "frameTypes": ["rust", "rust"],
            "value": 200,
            "retentionDate": retention,
        }),
        // After window: 10% parse_headers, 90% regex_scan_payload (regression!)
        json!({
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "profileId": Uuid::new_v4().to_string(),
            "time": fmt_ts(after_ts),
            "timeUnixNano": to_ns(after_ts),
            "profileType": "cpu",
            "stacktrace": [],
            "stacktraceHash": "hash-fast-v1",
            "frameTypes": ["rust", "rust"],
            "value": 100,
            "retentionDate": retention,
        }),
        json!({
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "profileId": Uuid::new_v4().to_string(),
            "time": fmt_ts(after_ts),
            "timeUnixNano": to_ns(after_ts),
            "profileType": "cpu",
            "stacktrace": [],
            "stacktraceHash": "hash-slow-v2",
            "frameTypes": ["rust", "rust"],
            "value": 900,
            "retentionDate": retention,
        }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    clickhouse
        .insert_json_each_row_bytes("ProfileSampleItemV3", samples_ndjson.as_bytes())
        .await?;

    let server = ch_db.server();
    let reads: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        ch_db.database(),
    )?);
    let exec = PgClickHouseToolExecutor::new(
        pool,
        Some(reads),
        ToolCallerContext {
            project_id,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    );

    // 1. get_profile_hotspots hydrates frameless rows -> regex_scan_payload is #1 at 90% self share!
    let hs_out = exec
        .execute_observability_tool(
            &project_id.to_string(),
            "get_profile_hotspots",
            json!({
                "serviceId": service_id.to_string(),
                "startTime": change_ts.to_rfc3339(),
                "endTime": now.to_rfc3339()
            })
            .as_object()
            .ok_or("args")?,
        )
        .await?;
    let hs: Value = serde_json::from_str(&hs_out.text)?;
    assert_eq!(hs["windowTotal"], json!(1000), "{hs}");
    assert_eq!(
        hs["hotspots"][0]["function"],
        json!("regex_scan_payload"),
        "{hs}"
    );
    assert_eq!(hs["hotspots"][0]["selfSharePct"], json!(90.0), "{hs}");

    // 2. compare_profiles detects +70% growth in regex_scan_payload across changeTime!
    let cmp_out = exec
        .execute_observability_tool(
            &project_id.to_string(),
            "compare_profiles",
            json!({
                "serviceId": service_id.to_string(),
                "changeTime": change_ts.to_rfc3339(),
                "windowMinutes": 60
            })
            .as_object()
            .ok_or("args")?,
        )
        .await?;
    let cmp: Value = serde_json::from_str(&cmp_out.text)?;
    assert_eq!(cmp["beforeWindow"]["totalValue"], json!(1000), "{cmp}");
    assert_eq!(cmp["afterWindow"]["totalValue"], json!(1000), "{cmp}");
    assert_eq!(
        cmp["slower"][0]["function"],
        json!("regex_scan_payload"),
        "{cmp}"
    );

    // 3. get_profile_function finds regex_scan_payload and its caller checkout_handler!
    let fn_out = exec
        .execute_observability_tool(
            &project_id.to_string(),
            "get_profile_function",
            json!({
                "serviceId": service_id.to_string(),
                "functionName": "regex_scan_payload",
                "startTime": change_ts.to_rfc3339(),
                "endTime": now.to_rfc3339()
            })
            .as_object()
            .ok_or("args")?,
        )
        .await?;
    let fn_json: Value = serde_json::from_str(&fn_out.text)?;
    assert_eq!(fn_json["found"], json!(true), "{fn_json}");
    assert!(
        fn_json["callers"]
            .as_array()
            .is_some_and(|c| c.iter().any(|x| x["function"] == "checkout_handler")),
        "expected caller checkout_handler in hydrated profile function: {fn_json}"
    );

    Ok(())
}

#[tokio::test]
async fn r3_t5_08_investigation_thread_prompt_and_viewer_scoped_command_tools() -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let scoped_id = Uuid::new_v4();
    let restricted_id = Uuid::new_v4();
    let allowed_label = Uuid::new_v4();
    let hidden_label = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let cluster_allowed = Uuid::new_v4();
    let cluster_hidden = Uuid::new_v4();
    let host_allowed = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId", "enableAi")
           VALUES ($1, 1, 'R3T508', $2, 'enterprise', TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("r3t508-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    for (uid, tag) in [
        (owner_id, "owner"),
        (scoped_id, "scoped"),
        (restricted_id, "restricted"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(uid)
        .bind(format!("{tag}-{}@example.com", uid.simple()))
        .bind(format!("User {tag}"))
        .bind(format!("{tag}-{}", uid.simple()))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $3, 'Allowed', $4, '#00ff00'),
                  ($2, 1, $3, 'Hidden', $5, '#ff0000')"#,
    )
    .bind(allowed_label)
    .bind(hidden_label)
    .bind(project_id)
    .bind(format!("al-{}", allowed_label.simple()))
    .bind(format!("hd-{}", hidden_label.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber"
           ) VALUES ($1, 1, $2, 'Pods OOMKilled', 'pods-oomkilled', $3, $4, 8)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "isGlobalLlm")
           VALUES (gen_random_uuid(), 1, $1, 'Project OpenAI', 'proj-openai', 'OpenAI', FALSE)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    // What the incident is linked to: two connected Kubernetes clusters (one Allowed, one
    // Hidden) and one connected host (Allowed).
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $3, 'prod-allowed', $4, $4),
                  ($2, 1, $3, 'prod-hidden', $5, $5)"#,
    )
    .bind(cluster_allowed)
    .bind(cluster_hidden)
    .bind(project_id)
    .bind(format!("ka-{}", cluster_allowed.simple()))
    .bind(format!("kh-{}", cluster_hidden.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesClusterLabel" ("kubernetesClusterId", "labelId")
           VALUES ($1, $2), ($3, $4)"#,
    )
    .bind(cluster_allowed)
    .bind(allowed_label)
    .bind(cluster_hidden)
    .bind(hidden_label)
    .execute(&pool)
    .await?;
    for cid in [cluster_allowed, cluster_hidden] {
        let aid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "KubernetesAiAgent" (
                   "_id", "version", "projectId", "kubernetesClusterId",
                   "connectionStatus", "lastAliveAt", "posture"
               ) VALUES ($1, 1, $2, $3, 'connected', NOW(), '{"inCluster":true}'::jsonb)"#,
        )
        .bind(aid)
        .bind(project_id)
        .bind(cid)
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1, 1, $2, 'web-host-1', $3, $3)"#,
    )
    .bind(host_allowed)
    .bind(project_id)
    .bind(format!("host-{}", host_allowed.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "HostLabel" ("hostId", "labelId") VALUES ($1, $2)"#)
        .bind(host_allowed)
        .bind(allowed_label)
        .execute(&pool)
        .await?;
    let host_agent_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" (
               "_id", "version", "projectId", "resourceType", "resourceId",
               "resourceIdentifier", "connectionStatus", "lastAliveAt", "posture"
           ) VALUES ($1, 1, $2, 'Host', $3, 'web-host-1', 'connected', NOW(), $4)"#,
    )
    .bind(host_agent_id)
    .bind(project_id)
    .bind(host_allowed)
    .bind(json!({
        "resourceType": "Host",
        "resourceIdentifier": format!("host-{}", host_allowed.simple()),
        "reachable": true,
    }))
    .execute(&pool)
    .await?;
    for cluster in [cluster_allowed, cluster_hidden] {
        sqlx::query(
            r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId")
               VALUES ($1, $2)"#,
        )
        .bind(incident_id)
        .bind(cluster)
        .execute(&pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "IncidentHost" ("incidentId", "hostId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(host_allowed)
        .execute(&pool)
        .await?;

    #[derive(Debug, Default)]
    struct CapturingLlm {
        seen: Mutex<Vec<AiLogRequest>>,
    }
    #[async_trait]
    impl ProjectLlm for CapturingLlm {
        async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
            Ok(())
        }
        async fn execute_with_logging(
            &self,
            request: AiLogRequest,
        ) -> Result<AiLogResponse, DbError> {
            self.seen.lock().push(request.clone());
            let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
            log.total_tokens = 20;
            Ok(AiLogResponse {
                content: "Checked.".to_string(),
                tool_calls: None,
                stop_reason: Some(StopReason::Stop),
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: log,
            })
        }
    }

    let captured = Arc::new(CapturingLlm::default());
    let auth = Arc::new(InMemoryAuthResolver::new("r3-t5-08-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_tenant_permissions(
        owner_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let mut scoped_perms = UserTenantAccessPermission {
        permissions: vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission {
                permission: "ReadKubernetesCluster".to_string(),
                label_ids: vec![allowed_label.to_string()],
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            },
            UserPermission {
                permission: "ReadHost".to_string(),
                label_ids: vec![allowed_label.to_string()],
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            },
        ],
        is_sso_sign_in_awaited: false,
    };
    auth.set_user_tenant_permissions(
        scoped_id.to_string(),
        project_id.to_string(),
        scoped_perms.clone(),
        Vec::new(),
    );
    auth.set_user_tenant_permissions(
        restricted_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectIncident")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let default_cfg = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("k".to_string()),
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: true,
        azure_api_version: None,
        request_timeout_in_seconds: None,
    };
    let ai_billing = Arc::new(AIBillingService::new(
        Arc::new(LocalCacheBackend::new(64)),
        Arc::new(AlwaysSucceedCharger),
    ));
    let pg_store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&db),
    ));
    let state = Arc::new(
        AiState::with_pipeline_store(
            default_cfg,
            ai_billing,
            Arc::new(CountingOkLlm {
                calls: Arc::new(AtomicUsize::new(0)),
            }),
            pg_store,
        )
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_project_llm(Arc::clone(&captured) as Arc<dyn ProjectLlm>),
    );
    let router = build_app_pipelines_router(state);

    // Asks as `uid`, waits until the answer is finished, and gives what the model was asked.
    let send_msg = |uid: Uuid, text: &'static str| {
        let auth = Arc::clone(&auth);
        let router = router.clone();
        let pool = pool.clone();
        let captured = Arc::clone(&captured);
        async move {
            let asked_before = captured.seen.lock().len();
            let tok = auth.sign_user_jwt(&UserSessionClaims {
                user_id: uid.to_string(),
                session_id: None,
                is_master_admin: false,
                exp: None,
            })?;
            let req = Request::builder()
                .method(Method::POST)
                .uri("/api/ai-investigation/conversation/send-message")
                .header("content-type", "application/json")
                .header("tenantid", project_id.to_string())
                .header("authorization", format!("Bearer {tok}"))
                .body(Body::from(
                    json!({
                        "subjectType": "incident",
                        "subjectId": incident_id.to_string(),
                        "content": text,
                    })
                    .to_string(),
                ))?;
            let resp = router.oneshot(req).await?;
            let st = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await?;
            let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            assert_eq!(st, StatusCode::OK, "thread send-message failed: {body}");
            let msg_id = Uuid::parse_str(
                body["assistantMessageId"]
                    .as_str()
                    .ok_or("missing assistantMessageId")?,
            )?;
            let status = tokio::time::timeout(Duration::from_secs(120), async {
                loop {
                    let status: String = sqlx::query_scalar(
                        r#"SELECT "status" FROM "AIConversationMessage" WHERE "_id" = $1"#,
                    )
                    .bind(msg_id)
                    .fetch_one(&pool)
                    .await?;
                    if status != "InProgress" {
                        return Ok::<String, sqlx::Error>(status);
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await??;
            assert_eq!(status, "Completed");
            let request = captured.seen.lock().get(asked_before).cloned();
            request.ok_or_else(|| Box::<dyn std::error::Error>::from("the model was not asked"))
        }
    };

    // 1. Owner turn: aligned operational-action prompt + all 3 read-only command tools offered!
    let owner_req = send_msg(owner_id, "Acknowledge this incident and check pods").await?;
    let owner_sys = owner_req
        .messages
        .first()
        .map(|m| m.content.as_str())
        .unwrap_or_default();
    assert!(owner_sys.contains("use the matching tool"));
    assert!(!owner_sys.contains("OneUptime AI cannot do it on this server yet"));
    assert!(!owner_sys.contains("You cannot open a terminal"));
    assert!(owner_sys.contains("run_kubectl"));
    assert!(owner_sys.contains("run_infrastructure_command"));
    assert!(!owner_sys.contains("Infrastructure out of view"));
    let owner_tools: Vec<String> = owner_req
        .tools
        .unwrap_or_default()
        .into_iter()
        .map(|t| t.name)
        .collect();
    for expected in [
        "list_command_targets",
        "run_kubectl",
        "run_infrastructure_command",
        "acknowledge_incident",
    ] {
        assert!(
            owner_tools.contains(&expected.to_string()),
            "owner thread missing {expected}: {owner_tools:?}"
        );
    }

    // 2. Label-scoped viewer: gets command tools AND Infrastructure-out-of-view notice!
    let scoped_req = send_msg(scoped_id, "List cluster pods").await?;
    let scoped_sys = scoped_req
        .messages
        .first()
        .map(|m| m.content.as_str())
        .unwrap_or_default();
    assert!(scoped_sys.contains("Infrastructure out of view"));
    let scoped_tools: Vec<String> = scoped_req
        .tools
        .unwrap_or_default()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert!(scoped_tools.contains(&"list_command_targets".to_string()));
    assert!(scoped_tools.contains(&"run_kubectl".to_string()));
    assert!(scoped_tools.contains(&"run_infrastructure_command".to_string()));

    // 3. Viewer-scoped executor enforces RBAC on list_command_targets & run_kubectl directly!
    let mut scoped_props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(scoped_id.to_string()),
        user_type: UserType::User,
        ..InteractionProps::default()
    };
    scoped_props
        .user_tenant_access_permission
        .insert(project_id.to_string(), std::mem::take(&mut scoped_perms));
    let scoped_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(scoped_id),
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    )
    .with_viewer_resource_access(Arc::clone(&db), scoped_props);

    let targets_out = scoped_exec
        .execute_observability_tool(&project_id.to_string(), "list_command_targets", &Map::new())
        .await?;
    let targets: Value = serde_json::from_str(&targets_out.text)?;
    let cluster_ids: Vec<&str> = targets["kubernetesClusters"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x["clusterId"].as_str()).collect())
        .unwrap_or_default();
    assert!(cluster_ids.contains(&cluster_allowed.to_string().as_str()));
    assert!(
        !cluster_ids.contains(&cluster_hidden.to_string().as_str()),
        "hidden cluster must be omitted from list_command_targets: {targets}"
    );
    let denied_kubectl = scoped_exec
        .execute_observability_tool(
            &project_id.to_string(),
            "run_kubectl",
            json!({
                "clusterId": cluster_hidden.to_string(),
                "command": "kubectl get pods"
            })
            .as_object()
            .ok_or("args")?,
        )
        .await;
    assert!(
        denied_kubectl.is_err(),
        "run_kubectl against hidden cluster must be denied"
    );

    // 4. Restricted viewer (no cluster/host read perms): NO command tools offered!
    let restricted_req = send_msg(restricted_id, "Can you run kubectl?").await?;
    let restricted_sys = restricted_req
        .messages
        .first()
        .map(|m| m.content.as_str())
        .unwrap_or_default();
    assert!(restricted_sys.contains("Infrastructure out of view"));
    let restricted_tools: Vec<String> = restricted_req
        .tools
        .unwrap_or_default()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert!(!restricted_tools.contains(&"list_command_targets".to_string()));
    assert!(!restricted_tools.contains(&"run_kubectl".to_string()));
    assert!(!restricted_tools.contains(&"run_infrastructure_command".to_string()));

    Ok(())
}
