use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_billing::BalanceRecharged;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::LocalCacheBackend;
use ou_db_pg::enterprise_features::CommunityEditionFeatures;
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_db_pg::{DbError, InteractionProps};
use ou_security::{ClientIpResolver, WrongComponentKeyLimit};
use ou_security_connectors::ConnectorTransport;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::agentic::{ObservabilityToolExecutor, ToolExecutionOutcome};
use crate::auto_remediation::pull_request_notes::PullRequestOpened;
use crate::billing::{AiBilling, AiCreditCharger, ChargeError, CustomerCharge, RechargeGuard};
use crate::code_webhooks::ProductNameSource;
use crate::governance::AutoRechargeCharger;
use crate::llm::{LLMProviderConfig, LLMUsage, LlmType};
use crate::notifications::RecordingAiNotificationSender;
use crate::pipelines::domain::{
    opt_str, AiFirstResponderHoldReleaser, AiState, AutoMergeEligibilityGate,
    ClosedLoopEventNotification, ClosedLoopEventPublisher, LiveAiBillingCharger,
};
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::memory::{InMemoryAiStore, InMemoryProject};
use crate::store::{
    AiDayUsage, AiLogStore, LlmLogRecord, LlmProviderRecord, ProjectAiRow, ProjectAiStore,
    ProjectBillingDetails, ProjectOwnerRecipient, RunCompletionUsage, TokensUsedQuery,
};
use crate::telemetry_read_scope::{TelemetryReadScopes, TelemetryScope};
use crate::tokens::AiTokenUsageSum;
use crate::AiError;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StubBrandName;

#[async_trait]
impl ProductNameSource for StubBrandName {
    async fn product_name(&self) -> Option<String> {
        Some("Acme Brand".to_string())
    }
}

#[derive(Debug)]
struct StubTelemetryScopes;

#[async_trait]
impl TelemetryReadScopes for StubTelemetryScopes {
    async fn read_scope(
        &self,
        _props: &InteractionProps,
        _table: &str,
    ) -> Result<TelemetryScope, String> {
        Ok(TelemetryScope::project_wide())
    }
}

#[derive(Debug)]
struct StubProjectLlm {
    allow: bool,
}

#[async_trait]
impl ProjectLlm for StubProjectLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        if self.allow {
            Ok(())
        } else {
            Err(DbError::BadData("ai disabled".to_string()))
        }
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("stub".to_string()))
    }
}

#[derive(Debug)]
struct FailingProjectStore {
    fail_provider: bool,
    fail_deduct: bool,
    fail_log: bool,
    provider: Option<LlmProviderRecord>,
    row: Option<ProjectAiRow>,
}

#[async_trait]
impl ProjectAiStore for FailingProjectStore {
    async fn project_ai_row(&self, _project_id: Uuid) -> Result<Option<ProjectAiRow>, DbError> {
        Ok(self.row.clone())
    }

    async fn project_billing_details(
        &self,
        _project_id: Uuid,
    ) -> Result<Option<ProjectBillingDetails>, DbError> {
        Ok(Some(ProjectBillingDetails {
            name: Some("Demo".to_string()),
            ..ProjectBillingDetails::default()
        }))
    }

    async fn deduct_ai_balance(
        &self,
        _project_id: Uuid,
        _amount_in_usd_cents: i64,
    ) -> Result<(), DbError> {
        if self.fail_deduct {
            Err(DbError::Database("deduct failed".to_string()))
        } else {
            Ok(())
        }
    }

    async fn credit_ai_balance(
        &self,
        _project_id: Uuid,
        _amount_in_usd_cents: i64,
    ) -> Result<(), DbError> {
        Ok(())
    }

    async fn claim_ai_credits_used_up_notice(&self, _project_id: Uuid) -> Result<bool, DbError> {
        Ok(true)
    }

    async fn project_owner_recipients(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<ProjectOwnerRecipient>, DbError> {
        Ok(vec![ProjectOwnerRecipient {
            user_id: Uuid::new_v4(),
            email: "owner@example.com".to_string(),
            name: Some("Owner".to_string()),
        }])
    }

    async fn resolve_pipeline_provider(
        &self,
        _project_id: Uuid,
    ) -> Result<Option<LlmProviderRecord>, DbError> {
        if self.fail_provider {
            Err(DbError::Database("provider lookup failed".to_string()))
        } else {
            Ok(self.provider.clone())
        }
    }

    async fn record_pipeline_llm_log(&self, _log: LlmLogRecord) -> Result<Option<Uuid>, DbError> {
        if self.fail_log {
            Err(DbError::Database("log failed".to_string()))
        } else {
            Ok(Some(Uuid::new_v4()))
        }
    }
}

#[derive(Debug)]
struct FailingLogStore;

#[async_trait]
impl AiLogStore for FailingLogStore {
    async fn create_log(&self, _record: LlmLogRecord) -> Result<Uuid, DbError> {
        Err(DbError::Database("explicit log store error".to_string()))
    }

    async fn project_usage_by_model_since(
        &self,
        _project_id: Uuid,
        _since: DateTime<Utc>,
    ) -> Result<AiDayUsage, DbError> {
        Ok(AiDayUsage::default())
    }

    async fn lane_usage_by_model_since(
        &self,
        _query: &TokensUsedQuery,
    ) -> Result<Vec<AiTokenUsageSum>, DbError> {
        Ok(Vec::new())
    }

    async fn run_completion_usage(&self, _ai_run_id: Uuid) -> Result<RunCompletionUsage, DbError> {
        Ok(RunCompletionUsage::default())
    }
}

#[derive(Debug)]
struct StubCreditCharger {
    fail: bool,
}

#[async_trait]
impl AiCreditCharger for StubCreditCharger {
    async fn record_marketplace_recharge(
        &self,
        _project_id: Uuid,
        _amount_in_usd: f64,
        _is_automatic: bool,
    ) -> Result<BalanceRecharged, ChargeError> {
        if self.fail {
            Err(ChargeError::Refused("declined".to_string()))
        } else {
            Ok(BalanceRecharged::Charged)
        }
    }

    async fn has_payment_methods(&self, _customer_id: Option<&str>) -> Result<bool, ChargeError> {
        Ok(!self.fail)
    }

    async fn charge_customer(
        &self,
        _charge: &CustomerCharge,
    ) -> Result<BalanceRecharged, ChargeError> {
        if self.fail {
            Err(ChargeError::Refused("card failed".to_string()))
        } else {
            Ok(BalanceRecharged::Charged)
        }
    }
}

#[derive(Debug)]
struct StubPublisher;

#[async_trait]
impl ClosedLoopEventPublisher for StubPublisher {
    async fn publish(&self, _event: ClosedLoopEventNotification) {}
}

#[derive(Debug)]
struct StubReleaser;

#[async_trait]
impl AiFirstResponderHoldReleaser for StubReleaser {
    async fn release_holds(
        &self,
        _project_id: &str,
        _is_alert: bool,
        _record_id: &str,
        _reason: &str,
    ) -> Result<u64, AiError> {
        Ok(1)
    }
}

#[derive(Debug)]
struct StubPrOpened;

#[async_trait]
impl PullRequestOpened for StubPrOpened {
    async fn opened(
        &self,
        _project_id: &str,
        _run_id: &str,
        _pull_request_url: &str,
        _title: &str,
    ) {
    }
}

#[derive(Debug)]
struct StubObsExecutor;

#[async_trait]
impl ObservabilityToolExecutor for StubObsExecutor {
    async fn execute_observability_tool(
        &self,
        _project_id: &str,
        _tool_name: &str,
        _arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        Ok(ToolExecutionOutcome {
            success: true,
            text: "{}".to_string(),
            row_count: Some(0),
            error_message: None,
            details: None,
        })
    }
}

#[test]
fn auto_merge_gate_and_opt_str_cover_all_branches() {
    let blocked = AutoMergeEligibilityGate::evaluate(false, false, 0, true);
    assert!(!blocked.eligible);
    assert_eq!(blocked.blockers.len(), 4);

    let too_many = AutoMergeEligibilityGate::evaluate(true, true, 16, false);
    assert!(!too_many.eligible);
    assert_eq!(too_many.blockers.len(), 1);

    let ok = AutoMergeEligibilityGate::evaluate(true, true, 3, false);
    assert!(ok.eligible);
    assert!(ok.blockers.is_empty());

    let mut map = Map::new();
    map.insert("a".to_string(), json!("  hi  "));
    map.insert("b".to_string(), json!("   "));
    map.insert("c".to_string(), json!(42));
    assert_eq!(opt_str(&map, "a"), Some("hi"));
    assert_eq!(opt_str(&map, "b"), None);
    assert_eq!(opt_str(&map, "c"), None);
    assert_eq!(opt_str(&map, "missing"), None);
}

#[tokio::test]
async fn ai_state_builders_live_charger_gate_and_usage_logging() -> TestResult {
    let project_id = Uuid::new_v4();
    let project_str = project_id.to_string();

    let default_provider = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("test-key".to_string()),
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: true,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };

    // LiveAiBillingCharger when billing disabled vs enabled with invalid/valid UUID.
    let store = Arc::new(InMemoryAiStore::new());
    store.put_project(
        project_id,
        InMemoryProject {
            ai: ProjectAiRow {
                enable_ai: true,
                ai_current_balance_in_usd_cents: 500,
                ..ProjectAiRow::default()
            },
            ..InMemoryProject::default()
        },
    );
    let billing_off = AiBilling::new(
        store.clone(),
        RechargeGuard::without_valkey(),
        false,
        Some(Arc::new(StubCreditCharger { fail: false })),
    );
    let charger_off = LiveAiBillingCharger::new(billing_off);
    charger_off.charge("not-a-uuid", 500).await?;

    let billing_on = AiBilling::new(
        store.clone(),
        RechargeGuard::without_valkey(),
        true,
        Some(Arc::new(StubCreditCharger { fail: true })),
    );
    let charger_on = LiveAiBillingCharger::new(billing_on.clone());
    assert!(charger_on.charge("bad-uuid", 500).await.is_err());
    assert!(charger_on.charge(&project_str, 500).await.is_err());

    // Builder methods on AiState
    let scopes: Arc<dyn TelemetryReadScopes> = Arc::new(StubTelemetryScopes);
    let trial_gate: Arc<dyn TrialFeatureGate> = Arc::new(NothingHeldBack);
    let connector_transport: Arc<dyn ConnectorTransport> =
        crate::llm_connections::guarded_transport(false, "1.0.0");
    let state = AiState::new(default_provider.clone())
        .with_telemetry_read_scopes(scopes)
        .with_remediation_round_counters(Arc::new(LocalCacheBackend::new(32)))
        .with_wrong_component_keys(
            Arc::new(WrongComponentKeyLimit::in_memory()),
            ClientIpResolver::default(),
        )
        .with_trial_gate(trial_gate)
        .with_llm_connector_transport(connector_transport)
        .with_observability_executor(Arc::new(StubObsExecutor))
        .with_dashboard_url("https://oneuptime.example/dashboard")
        .with_plan_limits(crate::setup_actions::plan_limits::PlanLimits::default())
        .with_closed_loop_publisher(Arc::new(StubPublisher))
        .with_first_responder_hold_releaser(Arc::new(StubReleaser))
        .with_run_feed(OnCallRunFeedRelay::default())
        .with_pull_request_opened(Arc::new(StubPrOpened))
        .with_connection_tokens_kept_off_global_runners(true)
        .with_notifier(Arc::new(RecordingAiNotificationSender::new()))
        .with_product_name(Arc::new(StubBrandName))
        .with_enterprise_features(Arc::new(CommunityEditionFeatures))
        .with_remediation_locks(Semaphore::in_process());

    assert!(state.telemetry_read_scopes().is_some());
    assert!(state.counts_wrong_agent_keys_together());
    assert!(state.llm_connector_transport().is_some());
    assert!(state.external_mcp_access().is_none());
    assert!(!state.has_project_llm());
    assert!(state.project_llm_service().is_none());
    assert!(!state.is_billing_enabled());
    assert!(state.run_limits_source().is_none());
    assert!(state.action_deps().is_none());
    assert!(!state.reads_telemetry());
    assert!(state.pull_request_opened().is_some());
    assert!(state.suggested_fixes().is_none());
    assert!(state.server_products().is_none());
    let _handoff = state.remediation_handoff_for("inv-1");

    // gate_ai_call with project_llm (valid + invalid UUID + disabled)
    let state_with_llm = AiState::new(default_provider.clone())
        .with_project_llm(Arc::new(StubProjectLlm { allow: true }));
    assert!(state_with_llm.has_project_llm());
    assert!(state_with_llm.project_llm_service().is_some());
    assert!(state_with_llm
        .gate_ai_call("not-uuid", "chat", None, None)
        .await
        .is_err());
    state_with_llm
        .gate_ai_call(&project_str, "chat", None, None)
        .await?;

    let state_llm_off = AiState::new(default_provider.clone())
        .with_project_llm(Arc::new(StubProjectLlm { allow: false }));
    assert!(state_llm_off
        .gate_ai_call(&project_str, "chat", None, None)
        .await
        .is_err());

    // gate_ai_call with live_billing + project_store: invalid UUID, not found, enable_ai=false, balance <= 0
    let empty_store = Arc::new(InMemoryAiStore::new());
    let notifier = Arc::new(RecordingAiNotificationSender::new());
    let live_billing = AiBilling::new(
        empty_store.clone(),
        RechargeGuard::without_valkey(),
        true,
        Some(Arc::new(StubCreditCharger { fail: true })),
    )
    .with_notifier(notifier.clone());
    let live_state = AiState::new(default_provider.clone())
        .with_live_billing(live_billing, empty_store.clone())
        .with_notifier(notifier.clone())
        .with_dashboard_url("https://app.example/dashboard");
    assert!(live_state.is_billing_enabled());
    assert!(live_state
        .gate_ai_call("bad-uuid", "chat", None, None)
        .await
        .is_err());
    assert!(live_state
        .gate_ai_call(&project_str, "chat", None, None)
        .await
        .is_err());

    empty_store.put_project(
        project_id,
        InMemoryProject {
            ai: ProjectAiRow {
                enable_ai: false,
                ai_current_balance_in_usd_cents: 100,
                ..ProjectAiRow::default()
            },
            ..InMemoryProject::default()
        },
    );
    assert!(live_state
        .gate_ai_call(&project_str, "chat", None, None)
        .await
        .is_err());

    empty_store.put_project(
        project_id,
        InMemoryProject {
            ai: ProjectAiRow {
                enable_ai: true,
                ai_current_balance_in_usd_cents: 0,
                ..ProjectAiRow::default()
            },
            ..InMemoryProject::default()
        },
    );
    let err = live_state
        .gate_ai_call(&project_str, "chat", None, None)
        .await;
    assert!(matches!(err, Err(AiError::PaymentRequired(_))));

    // record_usage_and_log: non-UUID early return + failing provider/deduct/log + billing deduction + notice
    let usage = LLMUsage {
        prompt_tokens: 1000,
        completion_tokens: 500,
        total_tokens: 0,
        cached_input_tokens: Some(100),
        cache_creation_tokens: Some(50),
    };
    live_state
        .record_usage_and_log("bad-uuid", "chat", "gpt-4o", &usage, None, None)
        .await;

    let global_provider = LlmProviderRecord {
        id: Uuid::new_v4(),
        project_id: None,
        name: Some("Global".to_string()),
        llm_type: Some("OpenAI".to_string()),
        is_global_llm: true,
        cost_per_million_tokens_in_usd_cents: Some(500),
        ..LlmProviderRecord::default()
    };

    let failing_store_1: Arc<dyn ProjectAiStore> = Arc::new(FailingProjectStore {
        fail_provider: true,
        fail_deduct: true,
        fail_log: true,
        provider: None,
        row: None,
    });
    let state_fail_1 = AiState::new(default_provider.clone())
        .with_live_billing(billing_on.clone(), failing_store_1)
        .with_log_store(Arc::new(FailingLogStore));
    state_fail_1
        .record_usage_and_log(&project_str, "chat", "gpt-4o", &usage, None, None)
        .await;

    let failing_store_2: Arc<dyn ProjectAiStore> = Arc::new(FailingProjectStore {
        fail_provider: false,
        fail_deduct: true,
        fail_log: true,
        provider: Some(global_provider.clone()),
        row: None,
    });
    let state_fail_2 = AiState::new(default_provider.clone())
        .with_live_billing(billing_on.clone(), failing_store_2);
    state_fail_2
        .record_usage_and_log(&project_str, "chat", "gpt-4o", &usage, None, None)
        .await;

    let low_store: Arc<dyn ProjectAiStore> = Arc::new(FailingProjectStore {
        fail_provider: false,
        fail_deduct: false,
        fail_log: false,
        provider: Some(global_provider),
        row: Some(ProjectAiRow {
            enable_ai: true,
            ai_current_balance_in_usd_cents: 0,
            ..ProjectAiRow::default()
        }),
    });
    let billing_low = AiBilling::new(
        low_store.clone(),
        RechargeGuard::without_valkey(),
        true,
        Some(Arc::new(StubCreditCharger { fail: true })),
    )
    .with_notifier(notifier.clone());
    let state_low = AiState::new(default_provider)
        .with_live_billing(billing_low, low_store)
        .with_notifier(notifier.clone());
    let started: DateTime<Utc> = Utc::now();
    state_low
        .record_usage_and_log_with_timing(
            &project_str,
            "chat",
            "gpt-4o",
            &LLMUsage {
                prompt_tokens: 1_000_000,
                completion_tokens: 500_000,
                total_tokens: 1_500_000,
                cached_input_tokens: None,
                cache_creation_tokens: None,
            },
            Some(&Uuid::new_v4().to_string()),
            Some(&Uuid::new_v4().to_string()),
            started,
        )
        .await;
    assert!(!notifier.emails().is_empty());
    Ok(())
}
