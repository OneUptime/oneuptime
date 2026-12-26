//! What OneUptime AI's triage of a security case asks its language model, over PostgreSQL with a
//! model that answers from a script.

use crate::security_case_triage_pg::ai_project;
use async_trait::async_trait;
use ou_ai::governance::{AIAgentRunLimits, AIRunLane, AIRunStopReason};
use ou_ai::run_limits::AiRunLimitsSource;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::DbError;
use ou_domain_platform::testing::security_case_ai_project::{Answer, TestResult};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The address the cases are about.
const ADDRESS: &str = "203.0.113.9";

/// The time limit of a project whose runs may take a second, and its model, whose every answer
/// takes longer.
#[derive(Debug)]
struct Late(Arc<dyn ProjectLlm>);

#[async_trait]
impl AiRunLimitsSource for Late {
    async fn read(&self, _project_id: &str, _lane: Option<AIRunLane>) -> AIAgentRunLimits {
        AIAgentRunLimits {
            max_wall_clock_ms: 1_000,
            ..AIAgentRunLimits::default()
        }
    }

    fn settings_url(
        &self,
        _project_id: &str,
        _reason: AIRunStopReason,
        _limits: &AIAgentRunLimits,
    ) -> Option<String> {
        None
    }
}

#[async_trait]
impl ProjectLlm for Late {
    async fn assert_project_ai_enabled(&self, project_id: Uuid) -> Result<(), DbError> {
        self.0.assert_project_ai_enabled(project_id).await
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        tokio::time::sleep(Duration::from_millis(1_100)).await;
        self.0.execute_with_logging(request).await
    }
}

/// It uses no more tools then, and is asked for its report all the same (#18150).
#[tokio::test]
async fn a_triage_whose_time_is_up_still_writes_what_it_found() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let mut shop = ai_project(&pool).await?;
    let late = Arc::new(Late(Arc::clone(&shop.services.runs.project_llm)));
    shop.services.runs.run_limits = Arc::<Late>::clone(&late);
    shop.services.runs.project_llm = late;
    let case = shop.open_case("Failed sign-ins", "High", ADDRESS).await?;
    let report = format!(
        "**Summary**\nA brute force from {ADDRESS} that ended in a success [C1].\n\n**Assessment**\nLikely malicious [C1].\n\nVerdict: malicious\nPriority: critical\nPlaybook: none"
    );
    let looks_then_writes = [
        Answer::Calls("query_security_cases", json!({})),
        Answer::Writes(report),
    ];
    shop.triage(case, looks_then_writes).await?;

    let asked = shop.model.asked();
    assert!(asked[0].tools.is_some() && asked[1].tools.is_none());
    let triaged = shop.case(case).await?;
    assert_eq!(triaged["aiVerdict"], "Likely Malicious");
    let report = triaged["aiTriageReport"].as_str().unwrap_or_default();
    for said in ["A brute force from", "time limit of 1 minute"] {
        assert!(report.contains(said), "{report}");
    }
    Ok(())
}
