//! OneUptime AI's conversion of one query of an import (Node's
//! `ImportQueryConversion`), for the routes that ask it: `MonitorAPI`'s and
//! `DashboardAPI`'s `/import/convert-query-with-ai`. The conversion is
//! [`ou_ai::import_query`], through the project's model ([`ProjectLlm`]); a
//! draft is checked by this server's PromQL engine
//! ([`ou_analytics_api::promql_check`]).

use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::import_query::{
    convert_import_query, read_import_query_conversion_request, PromQlDraftCheck,
};
use ou_ai::ProjectLlm;
use ou_analytics_api::promql_check::{find_promql_import_problem, PROMQL_FUNCTION_NAMES};
use ou_db_pg::DbError;
use ou_domain_core::state::AiQueryConverter;
use ou_domain_core::DomainError;
use ou_domain_platform::state::ImportQueryConverter;
use serde_json::{json, Value};
use uuid::Uuid;

/// This server's PromQL engine, as the conversion asks it.
#[derive(Debug, Clone, Copy, Default)]
pub struct EnginePromQlCheck;

impl PromQlDraftCheck for EnginePromQlCheck {
    fn function_names(&self) -> &'static [&'static str] {
        PROMQL_FUNCTION_NAMES
    }

    fn problem(&self, promql: &str) -> Option<String> {
        find_promql_import_problem(promql)
    }
}

/// The conversion as both routes ask it, through the project's model.
#[derive(Debug, Clone)]
pub struct LiveImportQueryConverter {
    llm: Arc<dyn ProjectLlm>,
}

impl LiveImportQueryConverter {
    /// The conversion through `llm` (the server's `AiService`).
    pub fn new(llm: Arc<dyn ProjectLlm>) -> Self {
        Self { llm }
    }

    /// Converts the query the import's preview sent in `body` for `project_id`, asked by
    /// `user_id`: for an alert rule (`is_for_monitor`) only the query is sent, as Node sent it.
    /// Answers `{ promQL, explanation }`.
    pub async fn convert(
        &self,
        project_id: &str,
        user_id: Option<&str>,
        body: &Value,
        is_for_monitor: bool,
    ) -> Result<Value, DbError> {
        let project_id = Uuid::parse_str(project_id.trim())
            .map_err(|_| DbError::BadData("Invalid projectId.".to_string()))?;
        let user_id = user_id.and_then(|id| Uuid::parse_str(id.trim()).ok());
        let mut request = read_import_query_conversion_request(body)?;
        if is_for_monitor {
            request.variable_names.clear();
        }
        let converted = convert_import_query(
            self.llm.as_ref(),
            &EnginePromQlCheck,
            project_id,
            user_id,
            &request,
            is_for_monitor,
        )
        .await?;
        Ok(json!({
            "promQL": converted.prom_ql,
            "explanation": converted.explanation,
        }))
    }
}

#[async_trait]
impl AiQueryConverter for LiveImportQueryConverter {
    async fn convert_query(
        &self,
        project_id: &str,
        user_id: Option<&str>,
        body: &Value,
        is_for_monitor: bool,
    ) -> Result<Value, DomainError> {
        Ok(self
            .convert(project_id, user_id, body, is_for_monitor)
            .await?)
    }
}

#[async_trait]
impl ImportQueryConverter for LiveImportQueryConverter {
    async fn convert_query(
        &self,
        project_id: &str,
        user_id: Option<&str>,
        body: &Value,
    ) -> Result<Value, DbError> {
        self.convert(project_id, user_id, body, false).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_ai::service::{AiLogRequest, AiLogResponse};
    use ou_ai::store::{LlmLogRecord, LlmLogStatus};
    use parking_lot::Mutex;
    use std::collections::VecDeque;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A project's model that answers as it is scripted to, and keeps what it was asked.
    #[derive(Debug, Default)]
    struct ScriptedModel {
        answers: Mutex<VecDeque<&'static str>>,
        asked: Mutex<Vec<AiLogRequest>>,
    }

    #[async_trait]
    impl ProjectLlm for ScriptedModel {
        async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
            Ok(())
        }

        async fn execute_with_logging(
            &self,
            request: AiLogRequest,
        ) -> Result<AiLogResponse, DbError> {
            let log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
            self.asked.lock().push(request);
            Ok(AiLogResponse {
                content: self
                    .answers
                    .lock()
                    .pop_front()
                    .unwrap_or_default()
                    .to_string(),
                tool_calls: None,
                stop_reason: None,
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: log,
            })
        }
    }

    /// An alert rule's query is sent without dashboard variables, and a
    /// draft this server's engine would not run is sent back with the
    /// engine's words before the answer is taken.
    #[tokio::test]
    async fn a_monitors_query_is_checked_by_this_servers_engine() -> TestResult {
        let model = Arc::new(ScriptedModel {
            answers: Mutex::new(VecDeque::from([
                r#"{"promql": "rate(http_requests_total)", "explanation": "x"}"#,
                r#"{"promql": "sum(rate(http_requests_total[5m])) > 10", "explanation": "Requests a second."}"#,
            ])),
            ..ScriptedModel::default()
        });
        let converter = LiveImportQueryConverter::new(Arc::clone(&model) as Arc<dyn ProjectLlm>);
        let project = Uuid::new_v4().to_string();
        let answer = AiQueryConverter::convert_query(
            &converter,
            &project,
            None,
            &json!({
                "language": "PromQL",
                "query": "sum(rate(http_requests_total{job=\"$job\"}[5m])) > 10",
                "variableNames": ["job"],
            }),
            true,
        )
        .await?;
        assert_eq!(
            answer,
            json!({
                "promQL": "sum(rate(http_requests_total[5m])) > 10",
                "explanation": "Requests a second.",
            })
        );
        let asked = model.asked.lock().clone();
        assert_eq!(asked.len(), 2);
        assert!(asked[0].messages[1].content.ends_with(
            r#""dashboardVariables":[],"usedFor":"an alert rule, evaluated every minute"}"#
        ));
        assert!(asked[0].messages[0]
            .content
            .contains(&PROMQL_FUNCTION_NAMES.join(", ")));
        assert_eq!(
            asked[1].messages[3].content,
            "That cannot be used: OneUptime's PromQL does not read this query: Argument 1 of rate() must be a range vector, but it is an instant vector. Add a range, such as [5m], after the selector.. Answer with the corrected JSON object only."
        );
        Ok(())
    }

    /// A dashboard's query keeps its variables; a body without a language
    /// is refused before the model is asked.
    #[tokio::test]
    async fn a_dashboards_query_keeps_its_variables() -> TestResult {
        let model = Arc::new(ScriptedModel {
            answers: Mutex::new(VecDeque::from([
                r#"{"promql": "avg(system_cpu_user{host=\"{{host}}\"})", "explanation": "CPU."}"#,
            ])),
            ..ScriptedModel::default()
        });
        let converter = LiveImportQueryConverter::new(Arc::clone(&model) as Arc<dyn ProjectLlm>);
        let project = Uuid::new_v4().to_string();
        let refused = ImportQueryConverter::convert_query(
            &converter,
            &project,
            None,
            &json!({ "query": "avg:system.cpu.user{*}" }),
        )
        .await;
        assert!(
            matches!(&refused, Err(DbError::BadData(message)) if message == "Say which language the query is in: PromQL or Datadog."),
            "{refused:?}"
        );
        assert!(model.asked.lock().is_empty());

        let answer = ImportQueryConverter::convert_query(
            &converter,
            &project,
            Some(&Uuid::new_v4().to_string()),
            &json!({
                "language": "Datadog",
                "query": "avg:system.cpu.user{host:$host}",
                "variableNames": ["host"],
            }),
        )
        .await?;
        assert_eq!(
            answer["promQL"],
            json!(r#"avg(system_cpu_user{host="{{host}}"})"#)
        );
        let asked = model.asked.lock().clone();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].user_id.is_some());
        assert!(asked[0].messages[1]
            .content
            .ends_with(r#""dashboardVariables":["host"],"usedFor":"a dashboard chart"}"#));
        Ok(())
    }
}
