//! What the AI Logs keep of an investigation and of a fix (#16995): people read them who may not
//! read incidents, so what the model was sent and what it wrote is not in them.

use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::hooks::register_model_hooks;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::{
    evaluate_rules_for_incident, AiService, LLMCompletionRequest, LLMCompletionResponse,
    LlmCompletionBackend, LlmError, StopReason,
};
use ou_db_pg::server_products::ServerProductsSource;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::support::{TestResult, World};

const NOT_KEPT: &str = "[Redacted — this content is private to the requesting user]";

/// What takes the previews out that were kept before.
const REDACTION: &str = include_str!(
    "../../../ou-db-pg/migrations/1809358000000-RedactPromptsOfInvestigationsAndFixes.sql"
);

/// An LLM provider that answers every request with what it read of the incident.
#[derive(Debug)]
struct Provider;

#[async_trait]
impl LlmCompletionBackend for Provider {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Ok(LLMCompletionResponse {
            content: "The payroll database was copied by an outsider.".to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage: None,
            model_name: None,
            reasoning: None,
        })
    }
}

impl World {
    /// The project's records, as the API reads them.
    pub(crate) fn records(&self) -> TestResult<Arc<PgService>> {
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &ServerProductsSource::default())?;
        Ok(Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        )))
    }

    /// The server's AI service, which writes the AI Logs, with `provider` behind it.
    pub(crate) fn ai_service(
        &self,
        records: &Arc<PgService>,
        provider: Arc<dyn LlmCompletionBackend>,
    ) -> Arc<AiService> {
        let store = Arc::new(PgAiStore::new(self.pool.clone(), Arc::clone(records)));
        Arc::new(AiService::new(
            store.clone(),
            store.clone(),
            store.clone(),
            AiUsage::new(
                store.clone(),
                store.clone(),
                store.clone(),
                AiDailyUsageCounter::without_valkey(),
                false,
            ),
            AiBilling::new(store, RechargeGuard::without_valkey(), false, None),
            provider,
        ))
    }

    /// An investigation of the incident, waiting for its turn.
    pub(crate) async fn queued_investigation(&self) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId")
               VALUES (1, $1, 'Investigation', 'Queued', $2) RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(self.incident_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Somebody of a team that watches what AI costs: they read the AI Logs and nothing else.
    fn cost_controller(&self) -> InteractionProps {
        let mut props = InteractionProps {
            user_id: Some(Uuid::new_v4().to_string()),
            tenant_id: Some(self.project_id.to_string()),
            ..InteractionProps::default()
        };
        props.user_tenant_access_permission.insert(
            self.project_id.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow("ReadLlmLog")],
            },
        );
        props
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn who_reads_ai_logs_but_no_incidents_reads_nothing_an_investigation_or_a_fix_wrote(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let restart = world
        .described_runbook("Restart checkout", "Rolls the checkout pods.", true)
        .await?;
    world
        .picking_rule("Fix checkout", "Suggest", &[restart])
        .await?;
    evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let fix = world.run_of(world.only_fix().await?).await?;
    let investigation = world.queued_investigation().await?;

    let records = world.records()?;
    let ai = world.ai_service(&records, Arc::new(Provider));
    for run in [investigation, fix] {
        world.work(run, &ai).await?;
    }

    let reader = world.cost_controller();
    let read = |table: &'static str, columns: &'static [&'static str]| {
        let (records, reader) = (Arc::clone(&records), reader.clone());
        async move {
            let table = find_table(table).ok_or("no such table")?;
            let select: Map<String, Value> = columns
                .iter()
                .map(|column| ((*column).to_string(), json!(true)))
                .collect();
            let found = records
                .find_by(
                    table,
                    Map::new(),
                    Some(&select),
                    None,
                    0,
                    100,
                    &reader,
                    false,
                )
                .await?;
            Ok::<_, Box<dyn std::error::Error>>(found.rows)
        }
    };
    assert!(read("Incident", &["title"]).await.is_err());
    let logs = read(
        "LlmLog",
        &["feature", "status", "requestPrompt", "responsePreview"],
    )
    .await?;
    for feature in ["AI Incident Investigation", "AI Remediation Planning"] {
        assert!(
            logs.iter()
                .any(|log| log.get("feature") == Some(&json!(feature))),
            "no log of {feature}: {logs:?}"
        );
    }
    for log in &logs {
        assert_eq!(log.get("status"), Some(&json!("Success")), "{log:?}");
        assert_eq!(log.get("requestPrompt"), Some(&json!(NOT_KEPT)), "{log:?}");
        assert_eq!(
            log.get("responsePreview"),
            Some(&json!(NOT_KEPT)),
            "{log:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn what_earlier_investigations_and_fixes_left_in_the_ai_logs_is_taken_out() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let text = Some("The payroll database was copied by an outsider.");
    // The log's feature, its prompt and answer before, and both after.
    let logs = [
        (
            "AI Incident Investigation",
            (text, text),
            (Some(NOT_KEPT), Some(NOT_KEPT)),
        ),
        (
            "AI Alert Investigation",
            (text, None),
            (Some(NOT_KEPT), None),
        ),
        (
            "AI Security Case Triage",
            (None, text),
            (None, Some(NOT_KEPT)),
        ),
        (
            "AI Insight Triage",
            (text, Some(NOT_KEPT)),
            (Some(NOT_KEPT), Some(NOT_KEPT)),
        ),
        (
            "AI Remediation Planning",
            (text, text),
            (Some(NOT_KEPT), Some(NOT_KEPT)),
        ),
        ("AI Remediation Execution", (None, None), (None, None)),
        ("Another Feature", (text, text), (text, text)),
    ];
    for (feature, (prompt, answer), _) in logs {
        sqlx::query(
            r#"INSERT INTO "LlmLog" (version, "projectId", feature, status, "requestPrompt", "responsePreview")
               VALUES (1, $1, $2, 'Success', $3, $4)"#,
        )
        .bind(world.project_id)
        .bind(feature)
        .bind(prompt)
        .bind(answer)
        .execute(&world.pool)
        .await?;
    }
    // Twice, as an interrupted upgrade may run it.
    for _ in 0..2 {
        sqlx::raw_sql(REDACTION).execute(&world.pool).await?;
    }
    for (feature, _, after) in logs {
        let kept: (Option<String>, Option<String>) = sqlx::query_as(
            r#"SELECT "requestPrompt", "responsePreview" FROM "LlmLog" WHERE feature = $1"#,
        )
        .bind(feature)
        .fetch_one(&world.pool)
        .await?;
        assert_eq!((kept.0.as_deref(), kept.1.as_deref()), after, "{feature}");
    }
    Ok(())
}
