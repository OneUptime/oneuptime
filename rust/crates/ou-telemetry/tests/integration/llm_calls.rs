//! What is stored of an AI call, and what the conversation page reads of it, beside what Node's
//! server made of the same calls (#17252, #17268).
//!
//! Node's results are in the fixture, written by running its `LlmSpanUtil`, `LlmMessageParser` and
//! `LlmCallKindUtil`: over the shapes of their own tests, every way a refusal opens, and a chat of
//! one, two and three questions as each instrumentation sends it.

use chrono::Utc;
use ou_telemetry::llm_calls::{read_call_content, LlmCallContent, LlmCallKind, LlmMessage};
use ou_telemetry::otlp_codec::{
    span_to_row, AnyValue, KeyValue, OtlpSpan, OtlpSpanEvent, RowMaterializeContext,
    ScalarEntityKeys, SpanItemV3,
};
use ou_telemetry::pipelines::{
    compile_scrub_rules, LlmModelPriceService, ScrubActionType, ScrubFieldsTarget,
    ScrubPatternType, ScrubRule, ScrubSidecars, SpanStatusMapping, TracePipeline,
    TracePipelineProcessor, TracePipelineService, TraceScrubRuleService,
};
use ou_testkit::on_a_server_thread;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &str = include_str!("../fixtures/node_llm_calls.json");

#[derive(Deserialize)]
struct NodeResults {
    /// Operation, model, tool's name, agent's name, and the kind Node says it is.
    kinds: Vec<(String, String, String, String, String)>,
    calls: Vec<NodeCall>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeCall {
    attributes: Map<String, Value>,
    #[serde(default)]
    events: Vec<Value>,
    #[serde(default)]
    status: i32,
    kind: String,
    issues: Vec<String>,
    issues_once_ok: Vec<String>,
    issues_once_failed: Vec<String>,
    question: String,
    /// What the conversation page shows.
    content: Option<Value>,
}

fn any_value(value: &Value) -> AnyValue {
    match value {
        Value::Null => AnyValue::Empty,
        Value::Bool(flag) => AnyValue::Bool(*flag),
        Value::Number(number) => number.as_i64().map_or_else(
            || AnyValue::Double(number.as_f64().unwrap_or_default()),
            AnyValue::Int,
        ),
        Value::String(text) => AnyValue::String(text.clone()),
        Value::Array(items) => AnyValue::Array(items.iter().map(any_value).collect()),
        Value::Object(map) => AnyValue::KvList(key_values(map)),
    }
}

fn key_values(map: &Map<String, Value>) -> Vec<KeyValue> {
    map.iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| KeyValue {
            key: key.clone(),
            value: any_value(value),
        })
        .collect()
}

/// The row ingest makes of a call sent with these attributes and events, before scrub rules.
fn row_of(attributes: &Map<String, Value>, events: &[Value], status: i32) -> SpanItemV3 {
    let span = OtlpSpan {
        trace_id: "0af7651916cd43dd8448eb211c80319c".to_string(),
        span_id: "b7ad6b7169203331".to_string(),
        name: "chat".to_string(),
        kind: 3,
        start_time_unix_nano: 1_767_225_600_000_000_000,
        end_time_unix_nano: 1_767_225_601_000_000_000,
        attributes: key_values(attributes),
        events: events
            .iter()
            .map(|event| OtlpSpanEvent {
                time_unix_nano: 1_767_225_600_500_000_000,
                name: event["name"].as_str().unwrap_or_default().to_string(),
                attributes: event["attributes"]
                    .as_object()
                    .map(key_values)
                    .unwrap_or_default(),
                dropped_attributes_count: 0,
            })
            .collect(),
        status_code: status,
        ..OtlpSpan::default()
    };
    let ctx = RowMaterializeContext {
        project_id: "proj-1".to_string(),
        primary_entity_id: "svc-1".to_string(),
        primary_entity_type: "Service".to_string(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        resource_stamps: BTreeMap::new(),
        retention_days: 15,
        now: Utc::now(),
    };
    let mut row = span_to_row(&span, None, None, &ctx);
    LlmModelPriceService::enrich_span(&mut row, &[]);
    row
}

fn row_of_json(attributes: &Value) -> SpanItemV3 {
    row_of(&attributes.as_object().cloned().unwrap_or_default(), &[], 1)
}

/// The issues of the call once a pipeline has left it with `status`, and its question.
fn stored(row: &SpanItemV3, status: i32) -> (Vec<String>, String) {
    let mut row = row.clone();
    row.status_code = Some(status);
    TracePipelineService::process_span(&mut row, &[], &[]);
    (row.llm_issues, row.llm_user_message_preview)
}

fn content_as_json(content: &LlmCallContent) -> Value {
    let messages = |messages: &[LlmMessage]| -> Vec<Value> {
        messages
            .iter()
            .map(|message| {
                json!({
                    "role": message.role,
                    "name": message.name,
                    "parts": message.parts,
                    "finishReason": message.finish_reason,
                })
            })
            .collect()
    };
    json!({
        "systemInstructions": content.system_instructions,
        "input": messages(&content.input),
        "output": messages(&content.output),
        "finishReasons": content.finish_reasons,
        "tool": content.tool.as_ref().map(|tool| json!({
            "id": tool.id,
            "name": tool.name,
            "arguments": tool.arguments,
            "result": tool.result,
        })),
        "evaluations": content.evaluations,
        "errorType": content.error_type,
    })
}

/// The same with each JSON text in it read, as its keys are in another order in Rust.
fn with_json_texts_read(value: Value) -> Value {
    match value {
        Value::String(text) if text.starts_with(['{', '[']) => {
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        }
        Value::Array(items) => items.into_iter().map(with_json_texts_read).collect(),
        Value::Object(map) => map
            .into_iter()
            .map(|(key, value)| (key, with_json_texts_read(value)))
            .collect(),
        scalar => scalar,
    }
}

/// The attributes with each map among them sent as its JSON text.
fn with_maps_as_texts(attributes: &Map<String, Value>) -> Map<String, Value> {
    attributes
        .iter()
        .map(|(key, value)| match value {
            Value::Object(_) => (key.clone(), json!(value.to_string())),
            _ => (key.clone(), value.clone()),
        })
        .collect()
}

#[test]
fn a_call_is_stored_with_the_kind_the_issues_and_the_question_node_reads() -> TestResult {
    let node: NodeResults = serde_json::from_str(NODE)?;
    let mut differences = Vec::new();
    for call in &node.calls {
        let row = row_of(&call.attributes, &call.events, call.status);
        let (issues, question) = stored(&row, call.status);
        // Node took a prompt sent as a map apart and found no question in it, but for one whose
        // messages are numbered. Here it is the prompt its JSON text is.
        let prompt = call.attributes.get("gen_ai.input.messages");
        let question_in_node = if prompt.is_some_and(Value::is_object) {
            let as_texts = with_maps_as_texts(&call.attributes);
            stored(&row_of(&as_texts, &call.events, call.status), call.status).1
        } else {
            call.question.clone()
        };
        for (what, here, in_node) in [
            ("kind", json!(row.llm_call_kind), json!(call.kind)),
            ("issues", json!(issues), json!(call.issues)),
            (
                "issues once a pipeline says it went well",
                json!(stored(&row, 1).0),
                json!(call.issues_once_ok),
            ),
            (
                "issues once a pipeline says it failed",
                json!(stored(&row, 2).0),
                json!(call.issues_once_failed),
            ),
            ("question", json!(question), json!(question_in_node)),
        ] {
            if here != in_node {
                differences.push(format!(
                    "{what} {here}, in Node {in_node}: {} {}",
                    json!(call.attributes),
                    json!(call.events)
                ));
            }
        }
    }
    assert!(node.calls.len() > 200);
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    Ok(())
}

#[test]
fn the_conversation_page_reads_a_call_as_node_does() -> TestResult {
    let node: NodeResults = serde_json::from_str(NODE)?;
    let mut read = 0;
    let mut differences = Vec::new();
    for call in node.calls {
        let Some(in_node) = call.content else {
            continue;
        };
        read += 1;
        let attributes = Value::Object(call.attributes);
        let here = content_as_json(&read_call_content(Some(&attributes), &call.events));
        let (here, in_node) = (with_json_texts_read(here), with_json_texts_read(in_node));
        if here != in_node {
            differences.push(format!(
                "{attributes}\n  here    {here}\n  in Node {in_node}"
            ));
        }
    }
    assert!(read > 150);
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    Ok(())
}

/// A name is taken apart at its dots into a map for each of its parts. It is read on a thread with
/// a server's stack, which parts without end would overflow: that ends the process.
#[test]
fn a_call_whose_answer_has_a_name_of_a_hundred_thousand_parts_is_stored() -> TestResult {
    let parts = ".a".repeat(100_000);
    let call = json!({
        "gen_ai.operation.name": "chat",
        "gen_ai.request.model": "gpt-4o",
        "gen_ai.response.finish_reasons": ["length"],
    });
    let name = format!("gen_ai.output.messages{parts}");
    let answer = json!([{ "role": "assistant", "content": "Your order", name: 1 }]);
    let mut in_an_attribute = call.as_object().cloned().unwrap_or_default();
    in_an_attribute.insert("gen_ai.output.messages".into(), json!(answer.to_string()));
    let name = format!("message.message{parts}");
    let choice = json!({
        "name": "gen_ai.choice",
        "attributes": { "message.content": "Your order", name: 1 },
    });
    let in_an_event = call.as_object().cloned().unwrap_or_default();
    for (attributes, events) in [(in_an_attribute, vec![]), (in_an_event, vec![choice])] {
        let issues = on_a_server_thread(move || {
            let row = row_of(&attributes, &events, 1);
            stored(&row, 1).0
        })?;
        assert_eq!(issues, vec!["cut_off"]);
    }
    Ok(())
}

/// A finish reason that is a text of a list that holds such a text, and so on: JSON reads each of
/// them anew, so its own limit does not end them.
#[test]
fn a_call_whose_finish_reason_is_texts_in_texts_without_end_is_stored() -> TestResult {
    let endless = (0..200).fold("content_filter".to_owned(), |inside, _| {
        let written = inside.replace('\\', r"\u005c").replace('"', r"\u0022");
        format!("{}\"{written}\"{}", "[".repeat(126), "]".repeat(126))
    });
    assert!(endless.len() < 300_000, "{} characters", endless.len());
    let call = json!({
        "gen_ai.operation.name": "chat",
        "gen_ai.request.model": "gpt-4o",
        "gen_ai.output.messages": r#"[{"role":"assistant","content":"Your order"}]"#,
    });
    for (key, value) in [
        ("gen_ai.response.finish_reasons", json!([endless])),
        ("gen_ai.response.finish_reason", json!(endless)),
    ] {
        let mut attributes = call.as_object().cloned().unwrap_or_default();
        attributes.insert(key.into(), value);
        attributes.insert("ai.response.finishReason".into(), json!(r#"[["length"]]"#));
        let issues = on_a_server_thread(move || stored(&row_of(&attributes, &[], 1), 1).0)?;
        assert_eq!(issues, vec!["cut_off"], "{key}");
    }
    Ok(())
}

#[test]
fn what_a_call_did_is_decided_by_its_operation_first() -> TestResult {
    let node: NodeResults = serde_json::from_str(NODE)?;
    let differences: Vec<String> = node
        .kinds
        .iter()
        .filter_map(|(operation, model, tool, agent, in_node)| {
            let here = json!(LlmCallKind::infer(operation, model, tool, agent));
            (here != json!(in_node)).then(|| {
                format!("operation {operation:?}, model {model:?}, tool {tool:?}, agent {agent:?}: {here}, in Node {in_node}")
            })
        })
        .collect();
    assert!(node.kinds.len() > 200);
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    Ok(())
}

/// A pipeline that gives every span of the attribute `outcome` the status its value names.
fn status_by_outcome() -> Vec<TracePipeline> {
    let status = |outcome: &str, status_code: i32| SpanStatusMapping {
        match_value: outcome.to_string(),
        status_code,
        status_message: None,
    };
    vec![TracePipeline {
        id: "status".to_string(),
        name: "Status by outcome".to_string(),
        filter_query: String::new(),
        sort_order: 1,
        processors: vec![TracePipelineProcessor::StatusRemapper {
            source_key: "outcome".to_string(),
            mappings: vec![status("fine", 1), status("broken", 2)],
        }],
    }]
}

#[test]
fn a_status_a_pipeline_changes_moves_only_whether_the_call_failed() {
    let cut_off = |outcome: &str, error_type: &str| {
        json!({
            "gen_ai.operation.name": "chat",
            "gen_ai.request.model": "gpt-4o",
            "gen_ai.response.finish_reasons": ["length"],
            "error.type": error_type,
            "outcome": outcome,
        })
    };
    for (sent, outcome, error_type, issues) in [
        (2, "fine", "", vec!["cut_off"]),
        (1, "broken", "", vec!["failed", "cut_off"]),
        (0, "none", "", vec!["cut_off"]),
        // It says itself that it failed, whatever its status.
        (2, "fine", "timeout", vec!["failed", "cut_off"]),
    ] {
        let attributes = cut_off(outcome, error_type);
        let mut row = row_of(
            &attributes.as_object().cloned().unwrap_or_default(),
            &[],
            sent,
        );
        TracePipelineService::process_span(&mut row, &status_by_outcome(), &[]);
        assert_eq!(row.llm_issues, issues, "{outcome} {error_type}");
    }
}

#[test]
fn a_question_is_kept_as_the_scrub_rules_left_it() {
    let rules = compile_scrub_rules(vec![ScrubRule {
        id: "r".to_string(),
        name: "Email addresses".to_string(),
        pattern_type: ScrubPatternType::Email,
        custom_regex: None,
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::All,
        service_id: None,
        attribute_keys: Vec::new(),
        sort_order: 0,
    }]);
    let question = "Where is order 4711? I am ada@example.com.";
    let history = json!([{ "role": "user", "parts": [{ "type": "text", "content": question }] }]);
    let chat = |attributes: Value| {
        let mut call = json!({ "gen_ai.operation.name": "chat", "gen_ai.request.model": "gpt-4o" });
        if let (Some(call), Some(more)) = (call.as_object_mut(), attributes.as_object()) {
            call.extend(more.clone());
        }
        row_of_json(&call)
    };
    let in_an_event = row_of(
        &json!({ "gen_ai.operation.name": "chat", "gen_ai.request.model": "gpt-4o" })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        &[json!({ "name": "gen_ai.user.message", "attributes": { "content": question } })],
        1,
    );
    for mut row in [
        chat(json!({ "gen_ai.input.messages": history })),
        chat(json!({ "gen_ai.input.messages": history.to_string() })),
        chat(json!({ "gen_ai.prompt.0.role": "user", "gen_ai.prompt.0.content": question })),
        chat(json!({
            "llm.input_messages.0.message.role": "user",
            "llm.input_messages.0.message.content": question,
        })),
        chat(json!({ "ai.prompt.messages": history.to_string() })),
        in_an_event,
    ] {
        TraceScrubRuleService::scrub_span(
            &mut row,
            &rules,
            "secret",
            Utc::now(),
            &mut ScrubSidecars::default(),
        );
        TracePipelineService::process_span(&mut row, &[], &[]);
        assert_eq!(
            row.llm_user_message_preview,
            "Where is order 4711? I am [REDACTED]."
        );
        // The names a call is found and priced by stay.
        assert_eq!(row.llm_request_model.as_deref(), Some("gpt-4o"));
        assert_eq!(row.llm_call_kind, "answer");
    }
}

#[test]
fn a_very_long_answer_is_judged_and_a_very_long_history_is_left_unread() {
    let chat = |key: &str, text: String| {
        row_of_json(&json!({
            "gen_ai.operation.name": "chat",
            "gen_ai.request.model": "gpt-4o",
            key: text,
        }))
    };
    let filler = "y".repeat(600_000);
    // Not read as JSON, and certainly not empty.
    let answer = json!([{ "role": "assistant", "content": filler }]).to_string();
    assert!(chat("gen_ai.output.messages", answer).llm_issues.is_empty());
    for opening in ["", "<think>Let me see.</think>"] {
        let refusal = format!("{opening}I'm sorry, but I can't help with that. {filler}");
        assert_eq!(
            chat("gen_ai.completion", refusal).llm_issues,
            vec!["refused"]
        );
    }
    let history = json!([
        { "role": "user", "content": filler },
        { "role": "user", "content": "And now?" }
    ])
    .to_string();
    let row = chat("gen_ai.input.messages", history);
    assert_eq!(stored(&row, 1).1, "");
}
