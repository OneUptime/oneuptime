//! What is stored of an AI call, and what the conversation page reads of it, beside what Node's
//! server made of the same calls (#17252, #17268).
//!
//! Node's results are in the fixture, written by running its `LlmSpanUtil`, `LlmMessageParser` and
//! `LlmCallKindUtil`: over the shapes of their own tests, every way a refusal opens, and a chat of
//! one, two and three questions as each instrumentation sends it.

use chrono::Utc;
use ou_telemetry::llm_calls::{
    message_text, read_call_content, LlmCallContent, LlmCallKind, LlmMessage, LlmMessagePartType,
    LlmToolRun,
};
use ou_telemetry::otlp_codec::{
    span_to_row, AnyValue, KeyValue, OtlpResource, OtlpSpan, OtlpSpanEvent, RowMaterializeContext,
    ScalarEntityKeys, SpanItemV3,
};
use ou_telemetry::pipelines::{
    compile_scrub_rules, LlmModelPriceService, LlmPriceOverrides, ScrubActionType,
    ScrubFieldsTarget, ScrubPatternType, ScrubRule, ScrubSidecars, SpanStatusMapping,
    TracePipeline, TracePipelineProcessor, TracePipelineService, TraceScrubRuleService,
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

/// The page that says where prompts and answers are read from.
const DOCUMENTATION: &str = include_str!(
    "../../../../../packages/App/FeatureSet/Docs/Content/en/telemetry/ai-llm-observability.md"
);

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
    LlmModelPriceService::enrich_span(&mut row, &LlmPriceOverrides::default());
    row
}

fn row_of_json(attributes: &Value) -> SpanItemV3 {
    row_of(&attributes.as_object().cloned().unwrap_or_default(), &[], 1)
}

/// No price is looked up for a name longer than any model's. The call is stored as one of an
/// unknown model is: with its name and its tokens, and with the cost that it gives itself.
#[test]
fn a_call_of_a_model_with_a_very_long_name_costs_what_it_says_itself() {
    let model = format!("{}gpt-4o", "us.".repeat(1_000));
    let mut call = json!({
        "gen_ai.request.model": model,
        "gen_ai.usage.input_tokens": 1_000,
    });
    let row = row_of_json(&call);
    assert_eq!(row.llm_request_model, Some(model));
    assert_eq!((row.llm_input_tokens, row.llm_cost), (1_000, 0.0));
    call["gen_ai.usage.cost"] = json!(0.25);
    assert_eq!(row_of_json(&call).llm_cost, 0.25);
}

/// The issues of the call once a pipeline has left it with `status`, and its question.
fn stored(row: &SpanItemV3, status: i32) -> (Vec<String>, String) {
    let mut row = row.clone();
    row.status_code = Some(status);
    TracePipelineService::process_span(&mut row, &[], &LlmPriceOverrides::default());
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
        let Some(mut in_node) = call.content else {
            continue;
        };
        read += 1;
        // One call has an answer in both its event and its attributes. The documentation names
        // the event first, and Node took the attribute.
        let key = "gen_ai.output.messages";
        let of_event = call.events.first().map(|event| &event["attributes"][key]);
        if call.attributes.contains_key(key) && of_event.is_some_and(Value::is_string) {
            assert_eq!(in_node["output"][0]["parts"][0]["text"], "From span");
            in_node["output"][0]["parts"][0]["text"] = json!("From event");
        }
        // Two messages of the model there that do not say why they ended are pieces of one
        // answer, of which Node's page showed the first.
        if let Some([first, next]) = in_node["output"].as_array().map(Vec::as_slice) {
            let is_piece = |message: &Value| {
                message["role"] == "assistant" && message["finishReason"] == json!("")
            };
            if call.attributes.contains_key(key) && is_piece(first) && is_piece(next) {
                let mut whole = first.clone();
                whole["parts"] = [first, next]
                    .into_iter()
                    .filter_map(|piece| piece["parts"].as_array())
                    .flatten()
                    .cloned()
                    .collect();
                in_node["output"] = json!([whole]);
            }
        }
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

/// The attributes and the events of a span that has a message of `text` at the place that the
/// documentation calls `name`. Without a text the place is there, and says nothing.
fn said_at(name: &str, list_key: &str, text: Option<&str>) -> (Map<String, Value>, Vec<Value>) {
    let content = text.map(|text| json!({ "content": text }));
    let list = json!(Value::from_iter(content.clone()).to_string());
    let of_event = |attributes: Value| json!({ "name": name, "attributes": attributes });
    let attribute = |key: String, value: Value| (Map::from_iter([(key, value)]), Vec::new());
    match name {
        "gen_ai.client.inference.operation.details" => {
            (Map::new(), vec![of_event(json!({ (list_key): list }))])
        }
        "gen_ai.user.message" | "gen_ai.choice" => {
            (Map::new(), vec![of_event(content.unwrap_or_default())])
        }
        indexed if indexed.contains(".N.") => {
            attribute(indexed.replace(".N.", ".0."), json!(text.unwrap_or("")))
        }
        list_of_messages => attribute(list_of_messages.to_string(), list),
    }
}

#[test]
fn messages_are_looked_for_in_the_order_that_the_documentation_tells() {
    let section = DOCUMENTATION
        .split_once("### Where prompts and answers are read from")
        .and_then(|(_, page)| page.split_once("\n## "))
        .map_or("", |(section, _)| section);
    let prompt = [
        "gen_ai.client.inference.operation.details",
        "gen_ai.input.messages",
        "gen_ai.user.message",
        "gen_ai.prompt.N.content",
        "llm.input_messages.N.message.content",
        "gen_ai.prompt",
        "ai.prompt.messages",
        "input.value",
    ];
    let answer = [
        "gen_ai.client.inference.operation.details",
        "gen_ai.output.messages",
        "gen_ai.choice",
        "gen_ai.completion.N.content",
        "llm.output_messages.N.message.content",
        "gen_ai.completion",
        "ai.response.text",
        "output.value",
    ];
    for (list_key, names) in [
        ("gen_ai.input.messages", prompt),
        ("gen_ai.output.messages", answer),
    ] {
        let on_the_page = names.map(|name| section.find(&format!("`{name}`")));
        assert!(on_the_page[0].is_some(), "{names:?}");
        assert!(on_the_page.is_sorted(), "{names:?} are at {on_the_page:?}");
        // The places before the first that says something are not there, or say nothing.
        for (first, are_there) in (0..=names.len()).flat_map(|at| [(at, false), (at, true)]) {
            let mut attributes = Map::new();
            let mut events = Vec::new();
            for (at, name) in names.into_iter().enumerate() {
                if at >= first || are_there {
                    let said = said_at(name, list_key, (at >= first).then_some(name));
                    attributes.extend(said.0);
                    events.extend(said.1);
                }
            }
            let call = read_call_content(Some(&Value::Object(attributes)), &events);
            let messages = if list_key == "gen_ai.input.messages" {
                call.input
            } else {
                call.output
            };
            let read: Vec<String> = messages
                .iter()
                .map(message_text)
                .filter(|text| !text.is_empty())
                .collect();
            let expected: Vec<&str> = names.get(first).copied().into_iter().collect();
            assert_eq!(read, expected, "those before it are there: {are_there}");
        }
    }

    // The instructions sent apart from the chat are looked for in the same order.
    let key = "gen_ai.system_instructions";
    for (in_the_event, read) in [(Some("Be brief."), "Be brief."), (None, "Be kind.")] {
        let event = json!({
            "name": "gen_ai.client.inference.operation.details",
            "attributes": { (key): json!([{ "type": "text", "content": in_the_event }]).to_string() },
        });
        let call = read_call_content(Some(&json!({ (key): "Be kind." })), &[event]);
        assert_eq!(call.system_instructions, read);
    }
}

/// A message as LangChain writes it down.
fn langchain_message(class: &str, type_name: &str, text: &str) -> Value {
    json!({
        "lc": 1,
        "type": "constructor",
        "id": ["langchain", "schema", "messages", class],
        "kwargs": { "content": text, "type": type_name },
    })
}

/// A model call of LangChain as OpenInference's instrumentation sends it: its messages in indexed
/// attributes, and beside them what LangChain was given and returned.
fn langchain_call(answer: &str, stopped: &str) -> Map<String, Value> {
    let question = "Where is my order 4711?";
    let given = json!({ "messages": [[
        langchain_message("SystemMessage", "system", "You help with orders."),
        langchain_message("HumanMessage", "human", question),
    ]] });
    let mut said = langchain_message("AIMessage", "ai", answer);
    said["kwargs"]["response_metadata"] = json!({
        "token_usage": { "completion_tokens": 12, "prompt_tokens": 30, "total_tokens": 42 },
        "model_name": "gpt-4o",
        "finish_reason": stopped,
    });
    said["kwargs"]["tool_calls"] = json!([]);
    let returned = json!({
        "generations": [[{
            "text": answer,
            "generation_info": { "finish_reason": stopped, "logprobs": null },
            "type": "ChatGeneration",
            "message": said,
        }]],
        "llm_output": { "model_name": "gpt-4o", "id": "chatcmpl-1" },
        "run": null,
        "type": "LLMResult",
    });
    let call = json!({
        "openinference.span.kind": "LLM",
        "llm.model_name": "gpt-4o",
        "llm.input_messages.0.message.role": "system",
        "llm.input_messages.0.message.content": "You help with orders.",
        "llm.input_messages.1.message.role": "user",
        "llm.input_messages.1.message.content": question,
        "llm.output_messages.0.message.role": "assistant",
        "llm.output_messages.0.message.content": answer,
        "input.value": given.to_string(),
        "input.mime_type": "application/json",
        "output.value": returned.to_string(),
        "output.mime_type": "application/json",
    });
    call.as_object().cloned().unwrap_or_default()
}

/// Whose each message is, and its text.
fn roles_and_texts(messages: &[LlmMessage]) -> Vec<(&str, String)> {
    messages
        .iter()
        .map(|message| (message.role.as_str(), message_text(message)))
        .collect()
}

/// The page, the list's preview and the checks of an answer read the same question and the same
/// answer of a call of LangChain, each only its text (#18639).
#[test]
fn a_langchain_call_is_read_as_its_question_and_its_answer() {
    let question = "Where is my order 4711?";
    for (answer, stopped, issues) in [
        ("It is on its way.", "stop", vec![]),
        (
            "I'm sorry, but I can't help with that.",
            "stop",
            vec!["refused"],
        ),
        ("It is on its", "length", vec!["cut_off"]),
        ("", "stop", vec!["empty"]),
    ] {
        let whole = langchain_call(answer, stopped);
        // Without the indexed attributes, as OpenInference sends it when it is told to hide them.
        let mut own_values_only = whole.clone();
        own_values_only.retain(|key, _| !key.contains("_messages."));
        for attributes in [whole, own_values_only] {
            let page = read_call_content(Some(&Value::Object(attributes.clone())), &[]);
            assert_eq!(
                roles_and_texts(&page.input),
                [
                    ("system", "You help with orders.".to_string()),
                    ("user", question.to_string())
                ]
            );
            assert_eq!(
                roles_and_texts(&page.output),
                [("assistant", answer.to_string())]
            );
            assert_eq!(page.finish_reasons, [stopped]);
            let row = row_of(&attributes, &[], 1);
            assert_eq!(stored(&row, 1), (issues_of(&issues), question.to_string()));
        }
    }
}

fn issues_of(names: &[&str]) -> Vec<String> {
    names.iter().map(ToString::to_string).collect()
}

/// What a step of a LangChain app was given and returned, in the forms it has beside a chat
/// model's: a model that completes a text, and messages with a type in place of a role.
#[test]
fn what_a_step_of_a_langchain_app_was_given_and_returned_is_read() {
    let read = |given: Value, returned: Value| {
        let step = json!({
            "openinference.span.kind": "CHAIN",
            "input.value": given.to_string(),
            "output.value": returned.to_string(),
        });
        let call = read_call_content(Some(&step), &[]);
        let owned = |messages: &[LlmMessage]| -> Vec<(String, String)> {
            let read = roles_and_texts(messages).into_iter();
            read.map(|(role, text)| (role.to_string(), text)).collect()
        };
        (owned(&call.input), owned(&call.output), call.finish_reasons)
    };
    let said = |role: &str, text: &str| (role.to_string(), text.to_string());

    let completion = json!({ "generations": [[{
        "text": "Paris.",
        "generation_info": { "finish_reason": "length" },
        "type": "Generation",
    }]] });
    assert_eq!(
        read(
            json!({ "prompts": ["The capital of France is"] }),
            completion
        ),
        (
            vec![said("user", "The capital of France is")],
            vec![said("assistant", "Paris.")],
            vec!["length".to_string()]
        )
    );

    let chat = json!({ "messages": [
        { "type": "human", "content": "Where is my order?", "additional_kwargs": {} },
        { "type": "ai", "content": "Let me look.", "tool_calls": [] },
    ] });
    let answer =
        json!({ "type": "AIMessageChunk", "content": [{ "type": "text", "text": "It shipped." }] });
    assert_eq!(
        read(chat, answer),
        (
            vec![
                said("user", "Where is my order?"),
                said("assistant", "Let me look.")
            ],
            vec![said("assistant", "It shipped.")],
            vec![]
        )
    );
}

/// OpenInference has the text of an answer in indexed attributes. That the model refused, and why
/// it stopped, are in the provider's answer alone.
#[test]
fn what_only_the_providers_answer_says_is_read_beside_the_indexed_one() {
    for (text, message, stopped, issues) in [
        (
            Some("It is on its"),
            json!({ "content": "It is on its" }),
            "length",
            ["cut_off"],
        ),
        (
            None,
            json!({ "refusal": "I can't help with that." }),
            "stop",
            ["refused"],
        ),
    ] {
        let mut call = json!({
            "openinference.span.kind": "LLM",
            "llm.model_name": "gpt-4o",
            "llm.output_messages.0.message.role": "assistant",
            "output.value": json!({
                "choices": [{ "index": 0, "message": message, "finish_reason": stopped }],
            }).to_string(),
        });
        if let Some(text) = text {
            call["llm.output_messages.0.message.content"] = json!(text);
        }
        let row = row_of_json(&call);
        assert_eq!(stored(&row, 1).0, issues);
        assert_eq!(
            read_call_content(Some(&call), &[]).finish_reasons,
            [stopped]
        );
    }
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

/// A model gives one for each answer it was asked for.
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

/// Gemini CLI has its own words for a model's answer and an agent's run.
#[test]
fn gemini_cli_s_words_for_what_a_call_did_are_known() {
    for (operation, kind) in [
        ("llm_call", "answer"),
        ("agent_call", "agent"),
        ("tool_call", "tool"),
        ("user_prompt", "other"),
    ] {
        let here = LlmCallKind::infer(operation, "gemini-2.5-flash", "", "gemini-cli");
        assert_eq!(json!(here), kind, "{operation}");
    }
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
        TracePipelineService::process_span(
            &mut row,
            &status_by_outcome(),
            &LlmPriceOverrides::default(),
        );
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
        service_name: None,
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
        TracePipelineService::process_span(&mut row, &[], &LlmPriceOverrides::default());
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

/// The JSON of `list` as Gemini CLI sends a long one: up to `last`, with the length it had.
fn cut_off_after(list: &Value, last: &str) -> String {
    let whole = list.to_string();
    let kept = whole.find(last).map_or(0, |at| at + last.len());
    format!(
        "{}...[TRUNCATED: original length {}]",
        &whole[..kept],
        whole.len()
    )
}

/// An answer of Gemini CLI: a list of the pieces it came in, none of which says why it ended.
fn in_pieces(pieces: &[Value]) -> Value {
    pieces
        .iter()
        .map(|part| json!({ "role": "model", "parts": [part] }))
        .chain([Value::Null])
        .collect()
}

#[test]
fn an_answer_that_came_in_pieces_is_one_answer() {
    let pieces = in_pieces(&[
        json!({ "text": "The person ", "thought": true }),
        json!({ "text": "wants a list.", "thought": true }),
        json!({ "text": "I'm sorry, but I can't" }),
        json!({ "text": " " }),
        json!({ "text": "Or can I?", "thought": true }),
        json!({ "text": "help with that.\n" }),
        json!({ "functionCall": { "id": "ls__call-1", "name": "ls", "args": { "in": "docs" } } }),
        json!({ "functionCall": { "id": "ls__call-2", "name": "ls", "args": { "in": "src" } } }),
        json!({ "text": "" }),
    ]);
    let row = row_of_json(&json!({
        "gen_ai.operation.name": "llm_call",
        "gen_ai.agent.name": "gemini-cli",
        "gen_ai.output.messages": pieces.to_string(),
    }));
    // The checks of an answer see all of it.
    assert_eq!(row.llm_issues, vec!["refused"]);

    let call = read_call_content(
        Some(&json!({ "gen_ai.output.messages": pieces.to_string() })),
        &[],
    );
    assert_eq!(call.output.len(), 1, "{:?}", call.output);
    let answer = &call.output[0];
    assert_eq!(answer.role, "assistant");
    assert!(!answer.cut_off);
    let of_type = |part_type: LlmMessagePartType| {
        answer
            .parts
            .iter()
            .filter(move |part| part.part_type == part_type)
    };
    let texts = |part_type| {
        of_type(part_type)
            .map(|part| part.text.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        texts(LlmMessagePartType::Text),
        vec!["I'm sorry, but I can't help with that.\n"]
    );
    assert_eq!(
        texts(LlmMessagePartType::Reasoning),
        vec!["The person wants a list.", "Or can I?"]
    );
    let asked: Vec<_> = of_type(LlmMessagePartType::ToolCall)
        .map(|part| (part.tool_call_id.as_deref(), part.arguments.as_deref()))
        .collect();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].0, Some("call-1"));
    assert_eq!(asked[1].0, Some("call-2"));
    assert!(asked[1]
        .1
        .is_some_and(|arguments| arguments.contains("src")));

    // Several answers to one question say why each of them ended.
    let several = json!([
        { "role": "assistant", "parts": [{ "type": "text", "content": "Yes." }], "finish_reason": "stop" },
        { "role": "assistant", "parts": [{ "type": "text", "content": "No." }], "finish_reason": "stop" },
    ]);
    let call = read_call_content(Some(&json!({ "gen_ai.output.messages": several })), &[]);
    assert_eq!(
        roles_and_texts(&call.output),
        vec![
            ("assistant", "Yes.".to_string()),
            ("assistant", "No.".to_string())
        ]
    );
}

#[test]
fn what_was_cut_off_is_read_as_far_as_it_goes() {
    let history = json!([
        { "role": "user", "parts": [{ "text": "What is in \"docs\"?" }] },
        { "role": "model", "parts": [{ "text": "Two files." }] },
        { "role": "user", "parts": [{ "text": "And in the first, line by line?" }] },
        { "role": "model", "parts": [{ "text": "It has three lines." }] },
    ]);
    let said = |last: &str| {
        let attributes = json!({ "gen_ai.input.messages": cut_off_after(&history, last) });
        let (_, question) = stored(&row_of_json(&attributes), 1);
        let input = read_call_content(Some(&attributes), &[]).input;
        // Only the last message is one whose end is missing.
        let cut_off = input.iter().position(|message| message.cut_off);
        assert_eq!(cut_off, input.len().checked_sub(1), "{last}");
        (
            input
                .iter()
                .map(|message| (message.role.clone(), message_text(message)))
                .collect::<Vec<_>>(),
            question,
        )
    };
    let of = |messages: &[(&str, &str)]| -> Vec<(String, String)> {
        messages
            .iter()
            .map(|(role, text)| (role.to_string(), text.to_string()))
            .collect()
    };
    let first = ("user", "What is in \"docs\"?");
    let second = ("assistant", "Two files.");
    assert_eq!(
        said("And in the first"),
        (
            of(&[first, second, ("user", "And in the first")]),
            "And in the first".to_string()
        )
    );
    assert_eq!(
        said("It has"),
        (
            of(&[
                first,
                second,
                ("user", "And in the first, line by line?"),
                ("assistant", "It has")
            ]),
            "And in the first, line by line?".to_string()
        )
    );
    assert_eq!(
        said("What is"),
        (of(&[("user", "What is")]), "What is".to_string())
    );
    // Cut off before it says anything: whose turn it was is known, and no JSON is shown.
    assert_eq!(said("[{"), (of(&[("user", "")]), String::new()));

    // An answer whose end is missing is not an empty one.
    let pieces = in_pieces(&[
        json!({ "text": "Two " }),
        json!({ "text": "files, I think." }),
    ]);
    for (last, text) in [("Two ", "Two "), ("files, I", "Two files, I"), ("[{", "")] {
        let attributes = json!({
            "gen_ai.operation.name": "chat",
            "gen_ai.output.messages": cut_off_after(&pieces, last),
        });
        assert!(row_of_json(&attributes).llm_issues.is_empty(), "{last}");
        let output = read_call_content(Some(&attributes), &[]).output;
        assert_eq!(
            roles_and_texts(&output),
            vec![("assistant", text.trim().to_string())],
            "{last}"
        );
        assert!(output[0].cut_off, "{last}");
    }

    // A text that only opens like a list is what was said, whole.
    for text in ["[BUG] It is slow", "[1, 2, 3] - sum these", "{name}, hello"] {
        let attributes = json!({ "gen_ai.input.messages": text });
        let input = read_call_content(Some(&attributes), &[]).input;
        assert_eq!(roles_and_texts(&input), vec![("user", text.to_string())]);
        assert!(!input[0].cut_off, "{text}");
    }
}

#[test]
fn what_an_app_puts_beside_a_question_is_no_part_of_the_question() {
    let context = "<session_context>\n\
                   This is the Gemini CLI. We are setting up the context for our chat.\n\
                   Today's date is Friday, December 25, 2026.\n\
                   My operating system is: linux\n\
                   </session_context>";
    let editor = "Here is the user's editor context as a JSON object. \
                  This is for your information only.\n```json\n{}\n```";
    let question = "What is in \"docs\"?";
    let asked = |texts: &[&str]| -> Value {
        let parts: Vec<Value> = texts.iter().map(|text| json!({ "text": text })).collect();
        json!([{ "role": "user", "parts": parts }])
    };
    let kept = |messages: String| {
        let row = row_of_json(&json!({ "gen_ai.input.messages": messages }));
        stored(&row, 1).1
    };

    let hook = "<hook_context>The tests ran.</hook_context>";
    let first = asked(&[context, editor, question, hook]);
    assert_eq!(kept(first.to_string()), question);
    assert_eq!(kept(cut_off_after(&first, "What is")), "What is");
    let attributes = json!({ "gen_ai.input.messages": first });
    let input = read_call_content(Some(&attributes), &[]).input;
    assert_eq!(roles_and_texts(&input), [("user", question.to_string())]);
    let told: Vec<&str> = input[0]
        .parts
        .iter()
        .filter(|part| part.part_type == LlmMessagePartType::AppContext)
        .map(|part| part.text.as_str())
        .collect();
    assert_eq!(told, [context, editor, hook]);

    // The question was cut off with the rest: the call still counts as one that says something.
    assert_eq!(
        kept(cut_off_after(&first, "Today's date")),
        "<session_context> This is the Gemini CLI. We are setting up the context for our chat. \
         Today's date"
    );

    // What a person says of such a text is their question, whole.
    let about = "Why is <session_context> in my prompt?";
    let with_all_of_it = format!("{context}\nWhy is this in my prompt?");
    for own in [about, with_all_of_it.as_str()] {
        let one_line = own.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(kept(asked(&[own]).to_string()), one_line);
    }
}

/// Gemini CLI says what a tool was asked and what it returned in the messages of its span.
#[test]
fn a_tool_run_of_gemini_cli_is_read_from_what_it_was_asked_and_returned() -> TestResult {
    let request = json!({
        "callId": "read_file__call-1",
        "name": "read_file",
        "args": { "path": "docs/first.md" },
        "isClientInitiated": false,
    });
    let response = json!({
        "callId": "read_file__call-1",
        "responseParts": [{
            "functionResponse": {
                "id": "read_file__call-1",
                "name": "read_file",
                "response": { "output": "Hello and welcome" },
            },
        }],
    });
    let returned = format!(r#"{{"status":"success","request":{request},"response":{response}}}"#);
    let run_with = |returned: &str| {
        let attributes = json!({
            "gen_ai.operation.name": "tool_call",
            "gen_ai.tool.name": "read_file",
            "gen_ai.tool.call_id": "read_file__call-1",
            "gen_ai.input.messages": request.to_string(),
            "gen_ai.output.messages": returned,
        });
        read_call_content(Some(&attributes), &[])
            .tool
            .ok_or("no tool ran")
    };
    let run = run_with(&returned)?;
    assert_eq!(
        (run.id.as_str(), run.name.as_str()),
        ("call-1", "read_file")
    );
    assert!(run.arguments.contains("docs/first.md") && !run.arguments.contains("callId"));
    assert!(run.result.contains("Hello and welcome") && !run.result.contains("callId"));
    assert!(!run.cut_off);

    // Cut off in what it returned, and in what it was asked, before that.
    for (last, result) in [("Hello and", Some("Hello and")), ("docs/first.md", None)] {
        let kept = returned.find(last).map_or(0, |at| at + last.len());
        let run = run_with(&format!("{}...[TRUNCATED]", &returned[..kept]))?;
        assert!(run.cut_off, "{last}");
        assert!(run.arguments.contains("docs/first.md"), "{last}");
        assert!(!run.result.contains("welcome"), "{run:?}");
        match result {
            Some(result) => assert!(run.result.contains(result), "{run:?}"),
            None => assert_eq!(run.result, ""),
        }
    }
    Ok(())
}

#[test]
fn instructions_are_read_from_the_json_of_a_text_and_of_a_message() {
    for instructions in [
        json!("Be brief.\nBe kind."),
        json!({ "parts": [{ "text": "Be brief.\nBe kind." }] }),
        json!([{ "text": "Be brief.\nBe kind." }]),
    ] {
        let whole = instructions.to_string();
        let end = whole.find(" kind.").unwrap_or_default();
        let cut_off = format!("{}...[TRUNCATED: original length 12001]", &whole[..end]);
        for (sent, read, is_cut_off) in [
            (whole.as_str(), "Be brief.\nBe kind.", false),
            (cut_off.as_str(), "Be brief.\nBe", true),
        ] {
            let attributes = json!({ "gen_ai.system_instructions": sent });
            let call = read_call_content(Some(&attributes), &[]);
            assert_eq!(call.system_instructions, read, "{sent}");
            assert_eq!(call.instructions_cut_off, is_cut_off, "{sent}");
        }
    }
}
