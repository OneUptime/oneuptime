//! An investigation and a fix are sent with every setting that the project's LLM provider has
//! under Additional Parameters, as its Test and Ask AI are (#18803): a provider that passes its
//! test works for them too.

use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::{
    build_provider_request_body, evaluate_rules_for_incident, LLMCompletionRequest,
    LLMCompletionResponse, LLMToolCall, LlmCompletionBackend, LlmError, LlmType, MessageRole,
    RequestAdaptation, StopReason,
};
use parking_lot::Mutex;
use serde_json::{json, Map};

use crate::support::{TestResult, World};

/// An LLM provider that keeps what it is sent. It reads the monitors once, then writes.
#[derive(Debug, Default)]
struct Provider {
    sent: Mutex<Vec<LLMCompletionRequest>>,
}

#[async_trait]
impl LlmCompletionBackend for Provider {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.sent.lock().push(request.clone());
        let mut offered = request.tools.iter().flatten();
        let has_read = request
            .messages
            .iter()
            .any(|message| message.role == MessageRole::Tool);
        let reads = !has_read && offered.any(|tool| tool.name == "query_monitors");
        Ok(LLMCompletionResponse {
            content: if reads {
                String::new()
            } else {
                "**Summary** - Checkout is down [C1].".to_string()
            },
            tool_calls: reads.then(|| {
                vec![LLMToolCall {
                    id: "call-1".to_string(),
                    name: "query_monitors".to_string(),
                    arguments: Map::new(),
                    arguments_parse_error: None,
                }]
            }),
            stop_reason: Some(if reads {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            }),
            usage: None,
            model_name: None,
            reasoning: None,
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_investigation_and_a_fix_are_sent_with_every_setting_of_the_projects_provider(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    // What the guide gives as its example, what turns a model's thinking off on a server of
    // one's own, and a field that only a gateway in front of the models knows.
    let settings = json!({
        "temperature": 0.9,
        "chat_template_kwargs": {"enable_thinking": false},
        "route": "eu-west"
    });
    let provider = world.llm_provider().await?;
    sqlx::query(r#"UPDATE "LlmProvider" SET "additionalParams" = $2 WHERE "_id" = $1"#)
        .bind(provider)
        .bind(&settings)
        .execute(&world.pool)
        .await?;
    let restart = world
        .described_runbook("Restart checkout", "Rolls the checkout pods.", true)
        .await?;
    world
        .picking_rule("Fix checkout", "Suggest", &[restart])
        .await?;
    evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let fix = world.run_of(world.only_fix().await?).await?;
    let investigation = world.queued_investigation().await?;

    let model = Arc::new(Provider::default());
    let ai = world.ai_service(&world.records()?, model.clone());
    for run in [investigation, fix] {
        world.work(run, &ai).await?;
    }

    // Every call of both was made: the investigation, its report's summary and how sure it is,
    // and the fix.
    let features: Vec<String> = sqlx::query_scalar(
        r#"SELECT DISTINCT "feature" FROM "LlmLog" WHERE "projectId" = $1 ORDER BY "feature""#,
    )
    .bind(world.project_id)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(
        features,
        [
            "AI Confidence Classification",
            "AI Incident Investigation",
            "AI Investigation TLDR",
            "AI Remediation Planning",
        ]
    );
    let sent = model.sent.lock().clone();
    assert!(sent.len() >= features.len(), "{} calls", sent.len());
    for request in &sent {
        let body = build_provider_request_body(
            request,
            "gpt-test",
            &RequestAdaptation::for_model(LlmType::OpenAI, "gpt-test"),
        );
        for (name, value) in settings.as_object().into_iter().flatten() {
            assert_eq!(body.get(name), Some(value), "{name} of {body}");
        }
    }
    Ok(())
}
