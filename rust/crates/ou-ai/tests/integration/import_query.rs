//! OneUptime AI converts one query of an import to PromQL as Node's
//! `ImportQueryConversion` did: only the query, its language and the
//! dashboard's variable names are sent; the answer is checked, sent back
//! once with what was wrong, and refused with the reason when it still does
//! not pass.

use std::collections::VecDeque;

use async_trait::async_trait;
use ou_ai::import_query::{
    convert_import_query, import_query_system_prompt, read_answer_json,
    read_import_query_conversion_request, ImportQueryConversionRequest, ImportQueryLanguage,
    PromQlDraftCheck, AI_IMPORT_QUERY_CONVERSION_FEATURE, IMPORT_QUERY_LANGUAGE_REQUIRED,
    IMPORT_QUERY_REQUIRED,
};
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{MessageRole, INTERACTIVE_AI_GENERATION_TIMEOUT_MS};
use ou_db_pg::DbError;
use parking_lot::Mutex;
use serde_json::{json, Value};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A project's model that answers as it is scripted to, and keeps what it was asked.
#[derive(Debug, Default)]
struct ScriptedModel {
    ai_off: bool,
    answers: Mutex<VecDeque<String>>,
    asked: Mutex<Vec<AiLogRequest>>,
}

impl ScriptedModel {
    fn answering(answers: &[&str]) -> Self {
        Self {
            answers: Mutex::new(answers.iter().map(|answer| answer.to_string()).collect()),
            ..Self::default()
        }
    }

    fn asked(&self) -> Vec<AiLogRequest> {
        self.asked.lock().clone()
    }
}

#[async_trait]
impl ProjectLlm for ScriptedModel {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        if self.ai_off {
            return Err(DbError::BadData(
                "AI is disabled for this project.".to_string(),
            ));
        }
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        self.asked.lock().push(request);
        let content = self.answers.lock().pop_front().unwrap_or_default();
        Ok(AiLogResponse {
            content,
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

/// The engine as the conversion asks it: two functions, and a draft that
/// names a range without a function refused.
#[derive(Debug)]
struct TwoFunctions;

impl PromQlDraftCheck for TwoFunctions {
    fn function_names(&self) -> &'static [&'static str] {
        &["avg_over_time", "rate"]
    }

    fn problem(&self, promql: &str) -> Option<String> {
        (promql.ends_with(']')).then(|| {
            "The query returns a range vector or text, which this cannot draw or compare."
                .to_string()
        })
    }
}

fn datadog(query: &str, variable_names: &[&str]) -> ImportQueryConversionRequest {
    ImportQueryConversionRequest {
        language: ImportQueryLanguage::Datadog,
        query: query.to_string(),
        variable_names: variable_names.iter().map(|name| name.to_string()).collect(),
    }
}

/// The Dashboard's body is read as Node read it: a language it names, the
/// query and the variable names, each as its type.
#[test]
fn the_import_previews_body_is_read_as_node_read_it() -> TestResult {
    let read = read_import_query_conversion_request(&json!({
        "language": "Datadog",
        "query": "avg:system.cpu.user{*}",
        "variableNames": ["host", 3, "env"],
        "projectId": "ignored",
    }))?;
    assert_eq!(read, datadog("avg:system.cpu.user{*}", &["host", "env"]));
    let read = read_import_query_conversion_request(&json!({ "language": "PromQL", "query": 3 }))?;
    assert_eq!(read.language, ImportQueryLanguage::PromQl);
    assert_eq!(read.query, "");
    assert!(read.variable_names.is_empty());
    for body in [
        json!({}),
        json!({ "language": "promql", "query": "up" }),
        json!([1]),
    ] {
        match read_import_query_conversion_request(&body) {
            Err(DbError::BadData(message)) => assert_eq!(message, IMPORT_QUERY_LANGUAGE_REQUIRED),
            other => return Err(format!("{body}: {other:?}").into()),
        }
    }
    Ok(())
}

/// A draft that passes is the answer: one call, with Node's prompt, the
/// query and the dashboard's variables, metered as Node metered it.
#[tokio::test]
async fn a_draft_that_passes_is_the_answer_of_one_call() -> TestResult {
    let model = ScriptedModel::answering(&[
        "```json\n{\"promql\": \" avg(avg_over_time(system_cpu_user{host=\\\"{{host}}\\\"}[$__interval])) \", \"explanation\": \"The average CPU.\"}\n```",
    ]);
    let project = Uuid::new_v4();
    let user = Uuid::new_v4();
    let converted = convert_import_query(
        &model,
        &TwoFunctions,
        project,
        Some(user),
        &datadog("  avg:system.cpu.user{host:$host}  ", &["host", ""]),
        false,
    )
    .await?;
    assert_eq!(
        converted.prom_ql,
        r#"avg(avg_over_time(system_cpu_user{host="{{host}}"}[$__interval]))"#
    );
    assert_eq!(converted.explanation, "The average CPU.");

    let asked = model.asked();
    assert_eq!(asked.len(), 1);
    let call = &asked[0];
    assert_eq!(call.project_id, project);
    assert_eq!(call.user_id, Some(user));
    assert_eq!(call.feature, AI_IMPORT_QUERY_CONVERSION_FEATURE);
    assert_eq!(call.max_tokens, Some(1200));
    assert_eq!(call.temperature, Some(0.0));
    assert_eq!(
        call.request_timeout_in_ms,
        Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS)
    );
    assert_eq!(call.request_retries, Some(0));
    assert!(!call.store_content_previews);
    assert_eq!(call.messages.len(), 2);
    assert_eq!(call.messages[0].role, MessageRole::System);
    assert_eq!(
        call.messages[0].content,
        import_query_system_prompt(&["avg_over_time", "rate"])
    );
    assert_eq!(call.messages[1].role, MessageRole::User);
    assert_eq!(
        call.messages[1].content,
        "Convert this query. Answer with the JSON object only.\n\n{\"language\":\"Datadog metric query\",\"query\":\"avg:system.cpu.user{host:$host}\",\"dashboardVariables\":[\"host\"],\"usedFor\":\"a dashboard chart\"}"
    );
    Ok(())
}

/// Node's prompt, word for word, with the functions this server runs.
#[test]
fn the_prompt_names_the_functions_the_engine_runs() -> TestResult {
    let prompt = import_query_system_prompt(&["avg_over_time", "rate"]);
    assert!(prompt.starts_with("You convert one query into PromQL that OneUptime runs over a project's own metrics. Answer with one JSON object and nothing else: {\"promql\": \"<the PromQL>\", \"explanation\": \"<one short sentence on what it reads>\"}. If it cannot be written in PromQL, answer {\"promql\": \"\", \"explanation\": \"<why, in one sentence>\"}.\n\nHow the project's metrics are named:\n- Metrics sent with Prometheus remote write keep their Prometheus names and labels (http_requests_total{job=\"api\", instance=\"10.0.0.1:9100\"}).\n"));
    assert!(prompt.contains("its \"by {tags}\" a \"by (labels)\""));
    assert!(prompt.contains("\n\nWhat you may write:\n- PromQL functions: avg_over_time, rate; the aggregations sum, avg, min, max, count, group, stddev, stdvar, topk, bottomk, quantile, count_values; offset and subqueries.\n- Grafana's $__interval, $__rate_interval and $__range, which the dashboard fills in.\n- A dashboard variable only as {{name}} inside a label matcher's quotes, as host=\"{{host}}\", and only the variables listed.\n"));
    assert!(prompt.ends_with("\n\nWrite one PromQL expression that returns numbers per series, never a range vector. Do not invent metric names: use the ones the query names."));
    Ok(())
}

/// A draft that does not pass is sent back once with what was wrong; the
/// second answer is the model's own reply to that.
#[tokio::test]
async fn a_draft_that_does_not_pass_is_sent_back_once_with_why() -> TestResult {
    let model = ScriptedModel::answering(&[
        "{\"promql\": \"system_cpu_user[5m]\", \"explanation\": \"x\"}",
        "Here it is: {\"promql\": \"avg_over_time(system_cpu_user[5m])\", \"explanation\": \"CPU.\"} done",
    ]);
    let converted = convert_import_query(
        &model,
        &TwoFunctions,
        Uuid::new_v4(),
        None,
        &datadog("avg:system.cpu.user{*}", &[]),
        true,
    )
    .await?;
    assert_eq!(converted.prom_ql, "avg_over_time(system_cpu_user[5m])");
    let asked = model.asked();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].user_id, None);
    assert!(asked[0].messages[1]
        .content
        .ends_with("\"usedFor\":\"an alert rule, evaluated every minute\"}"));
    let retry = &asked[1].messages;
    assert_eq!(retry.len(), 4);
    assert_eq!(retry[2].role, MessageRole::Assistant);
    assert_eq!(
        retry[2].content,
        "{\"promql\": \"system_cpu_user[5m]\", \"explanation\": \"x\"}"
    );
    assert_eq!(retry[3].role, MessageRole::User);
    assert_eq!(
        retry[3].content,
        "That cannot be used: The query returns a range vector or text, which this cannot draw or compare.. Answer with the corrected JSON object only."
    );
    Ok(())
}

/// Two drafts that do not pass, or an answer that is not the JSON asked
/// for, are refused with the last reason; an empty query says why.
#[tokio::test]
async fn what_never_passes_is_refused_with_the_reason() -> TestResult {
    let model = ScriptedModel::answering(&["not json at all", "{\"promql\": \"x[5m]\"}"]);
    let refused = convert_import_query(
        &model,
        &TwoFunctions,
        Uuid::new_v4(),
        None,
        &datadog("avg:x{*}", &[]),
        false,
    )
    .await;
    match refused {
        Err(DbError::BadData(message)) => assert_eq!(
            message,
            "OneUptime AI could not write PromQL OneUptime runs for this query (The query returns a range vector or text, which this cannot draw or compare.). Convert it by hand after the import, or leave it out."
        ),
        other => return Err(format!("{other:?}").into()),
    }
    assert_eq!(model.asked().len(), 2);
    assert_eq!(
        model.asked()[1].messages[3].content,
        "That cannot be used: the answer was not the JSON object asked for. Answer with the corrected JSON object only."
    );

    let model = ScriptedModel::answering(&[
        "{\"promql\": \"\", \"explanation\": \"Datadog's anomalies() has no PromQL form... \"}",
    ]);
    match convert_import_query(
        &model,
        &TwoFunctions,
        Uuid::new_v4(),
        None,
        &datadog("anomalies(avg:x{*}, 'basic', 2)", &[]),
        false,
    )
    .await
    {
        Err(DbError::BadData(message)) => assert_eq!(
            message,
            "OneUptime AI could not convert this query. Datadog's anomalies() has no PromQL form. Convert it by hand after the import, or leave it out."
        ),
        other => return Err(format!("{other:?}").into()),
    }
    assert_eq!(model.asked().len(), 1);

    let model = ScriptedModel::answering(&[]);
    for query in ["   ".to_string(), "x".repeat(4001)] {
        match convert_import_query(
            &model,
            &TwoFunctions,
            Uuid::new_v4(),
            None,
            &datadog(&query, &[]),
            false,
        )
        .await
        {
            Err(DbError::BadData(message)) if query.trim().is_empty() => {
                assert_eq!(message, IMPORT_QUERY_REQUIRED)
            }
            Err(DbError::BadData(message)) => assert_eq!(
                message,
                "This query is longer than 4000 characters, more than OneUptime AI converts at once. Shorten it, or convert it by hand."
            ),
            other => return Err(format!("{other:?}").into()),
        }
    }
    assert!(model.asked().is_empty());
    Ok(())
}

/// A project with AI off is refused before any call is made.
#[tokio::test]
async fn a_project_with_ai_off_is_refused_before_any_call() -> TestResult {
    let model = ScriptedModel {
        ai_off: true,
        ..ScriptedModel::answering(&["{\"promql\": \"up\"}"])
    };
    match convert_import_query(
        &model,
        &TwoFunctions,
        Uuid::new_v4(),
        None,
        &datadog("avg:x{*}", &[]),
        false,
    )
    .await
    {
        Err(DbError::BadData(message)) => assert_eq!(message, "AI is disabled for this project."),
        other => return Err(format!("{other:?}").into()),
    }
    assert!(model.asked().is_empty());
    Ok(())
}

/// The JSON in an answer is read from a code fence when there is one, else
/// from the first brace to the last.
#[test]
fn the_json_in_an_answer_is_read_from_its_fence_or_its_braces() -> TestResult {
    assert_eq!(
        read_answer_json("```\n{\"promql\": \"up\"}\n```\ntrailing").map(Value::Object),
        Some(json!({ "promql": "up" }))
    );
    assert_eq!(
        read_answer_json("Sure! {\"promql\": \"up\", \"explanation\": \"a\"} Hope it helps.")
            .map(Value::Object),
        Some(json!({ "promql": "up", "explanation": "a" }))
    );
    assert_eq!(read_answer_json("[1, 2]"), None);
    assert_eq!(read_answer_json("} {"), None);
    assert_eq!(read_answer_json("{not json}"), None);
    // Nearly empty values take a hundred times their length in memory.
    let value = format!("{}0{}", "{\"\":".repeat(100), "}".repeat(100));
    let values =
        |count: usize| format!("{{\"promql\":[{}]}}", vec![value.as_str(); count].join(","));
    assert!(read_answer_json(&values(100)).is_some());
    assert_eq!(read_answer_json(&values(5_000)), None);
    Ok(())
}
