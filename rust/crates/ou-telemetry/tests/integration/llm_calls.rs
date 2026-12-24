//! What is stored of an AI call, and what the conversation page reads of it, beside what Node's
//! server made of the same calls (#17252, #17268).
//!
//! Node's results are in the fixture, written by running its `LlmSpanUtil`, `LlmMessageParser` and
//! `LlmCallKindUtil`: over the shapes of their own tests, every way a refusal opens, and a chat of
//! one, two and three questions as each instrumentation sends it.

use chrono::Utc;
use ou_telemetry::llm_calls::{
    read_call_content, LlmCallContent, LlmCallKind, LlmMessage, LlmToolRun,
};
use ou_telemetry::otlp_codec::{
    span_to_row, AnyValue, KeyValue, OtlpResource, OtlpSpan, OtlpSpanEvent, RowMaterializeContext,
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
/// The names under which Node's server, and the dashboard still, read an AI call.
const CONVENTIONS: &str =
    include_str!("../../../../../packages/Common/Types/Telemetry/LlmConventions.ts");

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
    row_with_resource(attributes, &Map::new(), events, status)
}

fn row_with_resource(
    attributes: &Map<String, Value>,
    resource: &Map<String, Value>,
    events: &[Value],
    status: i32,
) -> SpanItemV3 {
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
    let resource = OtlpResource {
        attributes: key_values(resource),
        dropped_attributes_count: 0,
    };
    let mut row = span_to_row(&span, Some(&resource), None, &ctx);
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

/// A model gives one for each answer it was asked for. Compared one by one, all of these would take
/// longer than a test may.
#[test]
fn a_call_has_a_limited_number_of_finish_reasons() {
    let reasons: Vec<String> = (0..300_000).map(|n| format!("reason-{n}")).collect();
    let attributes = json!({ "gen_ai.response.finish_reasons": reasons.join(",") });
    let read = read_call_content(Some(&attributes), &[]).finish_reasons;
    assert_eq!(read, reasons[..128]);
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

/// The attribute names in one of Node's lists, each alone on its line there.
fn names_in(list: &str) -> Vec<String> {
    let names: Vec<String> = CONVENTIONS
        .split_once(&format!("export const {list}: Array<string> = ["))
        .and_then(|(_, list)| list.split_once("];"))
        .map_or("", |(list, _)| list)
        .lines()
        .filter_map(|line| line.trim().strip_prefix('"')?.strip_suffix("\","))
        .map(str::to_string)
        .collect();
    assert!(!names.is_empty(), "{list}");
    names
}

#[test]
fn whose_call_it_was_is_read_under_every_name_node_reads_and_the_first_decides() {
    type Column = fn(SpanItemV3) -> Option<String>;
    let columns: [(&str, Column); 3] = [
        ("LlmUserIdBaseAttributeKeys", |row| row.llm_user_id),
        ("LlmUserEmailBaseAttributeKeys", |row| row.llm_user_email),
        ("LlmTeamBaseAttributeKeys", |row| row.llm_team),
    ];
    let model = || Map::from_iter([("gen_ai.request.model".to_string(), json!("gpt-4o"))]);
    let named = |by: &str, names: &[String]| -> Map<String, Value> {
        names
            .iter()
            .map(|name| (name.clone(), json!(format!("{name} of the {by}"))))
            .collect()
    };
    for (list, column) in columns {
        let names = names_in(list);
        for (first, name) in names.iter().enumerate() {
            let later = &names[first..];
            let mut call = model();
            call.extend(named("call", later));
            let row = row_with_resource(&call, &named("resource", &names), &[], 1);
            assert_eq!(column(row), Some(format!("{name} of the call")));
            let row = row_with_resource(&model(), &named("resource", later), &[], 1);
            assert_eq!(column(row), Some(format!("{name} of the resource")));
        }
    }

    // The customer of an app that calls a model is nobody who spends.
    let customer = names_in("LlmEndUserBaseAttributeKeys");
    let mut call = model();
    call.extend(named("call", &customer));
    let row = row_with_resource(&call, &named("resource", &customer), &[], 1);
    let nobody = (None, None, None);
    assert_eq!((row.llm_user_id, row.llm_user_email, row.llm_team), nobody);
}

#[test]
fn a_team_is_told_by_its_alias_where_no_other_name_of_it_is_sent() {
    let team = |more: Value| {
        let mut call = json!({
            "gen_ai.request.model": "gpt-4o",
            "litellm.metadata.user_api_key_team_alias": "Platform",
        });
        if let (Some(call), Some(more)) = (call.as_object_mut(), more.as_object()) {
            call.extend(more.clone());
        }
        row_of_json(&call).llm_team
    };
    assert_eq!(team(json!({})).as_deref(), Some("Platform"));
    let id = json!({ "litellm.metadata.user_api_key_team_id": "team-1" });
    assert_eq!(team(id).as_deref(), Some("team-1"));
}

#[test]
fn a_tool_run_is_read_under_every_name_node_reads() {
    for name in names_in("LlmToolNameAttributeKeys") {
        let row = row_of_json(&json!({ (name.as_str()): "weather" }));
        assert_eq!(
            (row.is_llm_span, row.llm_call_kind.as_str()),
            (true, "tool"),
            "{name}"
        );
        assert_eq!(row.llm_tool_name.as_deref(), Some("weather"), "{name}");
    }
    type Part = fn(LlmToolRun) -> String;
    let parts: [(&str, Part); 3] = [
        ("LlmToolCallIdAttributeKeys", |run| run.id),
        ("LlmToolCallArgumentsAttributeKeys", |run| run.arguments),
        ("LlmToolCallResultAttributeKeys", |run| run.result),
    ];
    for (list, part) in parts {
        for name in names_in(list) {
            let run = json!({ "ai.toolCall.name": "weather", (name.as_str()): "sent" });
            let read = read_call_content(Some(&run), &[]).tool.map(part);
            assert_eq!(read.as_deref(), Some("sent"), "{name}");
        }
    }
}

/// A library that calls Azure through OpenAI's own says "openai", and only the address it called
/// tells them apart (#17435).
#[test]
fn a_call_is_filed_under_the_provider_it_went_to() {
    for (reported, address, provider) in [
        ("openai", "x.openai.azure.com", "azure.ai.openai"),
        ("openai", "x.cognitiveservices.azure.com", "azure.ai.openai"),
        ("OpenAI", "x.openai.azure.us:443", "azure.ai.openai"),
        (
            "openai",
            "https://X.OpenAI.Azure.cn/openai/v1",
            "azure.ai.openai",
        ),
        ("openai", "x.models.ai.azure.com", "azure.ai.inference"),
        ("openai", "x.inference.ai.azure.com", "azure.ai.inference"),
        ("anthropic", "x.services.ai.azure.com", "anthropic"),
        (
            "az.ai.inference",
            "x.services.ai.azure.com",
            "azure.ai.inference",
        ),
        ("openai", "openai.azure.com.example.org", "openai"),
        ("openai", "api.openai.com", "openai"),
        ("HuggingFace", "", "HuggingFace"),
        ("Replicate", "", "Replicate"),
        (" MyGateway ", "", "MyGateway"),
        ("gemini", "", "gcp.gemini"),
        ("mistral", "", "mistral_ai"),
        ("xai", "", "x_ai"),
        ("azure", "", "azure.ai.openai"),
    ] {
        for (system_key, address_key) in [
            ("gen_ai.system", "server.address"),
            ("gen_ai.provider.name", "gen_ai.openai.api_base"),
        ] {
            let row = row_of_json(&json!({
                system_key: reported, address_key: address, "gen_ai.request.model": "a-model",
            }));
            assert_eq!(
                row.llm_system.as_deref(),
                Some(provider),
                "{reported} at {address}"
            );
        }
    }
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
