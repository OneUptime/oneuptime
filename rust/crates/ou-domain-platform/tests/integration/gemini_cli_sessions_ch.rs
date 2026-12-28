//! Sessions of Gemini CLI, sent as it sends them once it is set up as its page says. Its spans
//! say the model, the tokens and the session, and name nobody; its token metric names whoever is
//! signed in, and the session.

use crate::ai_calls_pg_ch::{answer_of, key_values, router_of, send_request, TestResult, TABLES};
use async_trait::async_trait;
use axum::http::request::Parts;
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::caller::CallerResolver;
use ou_analytics_api::scope::CallerContext;
use ou_analytics_api::{analytics_router, AnalyticsApiError, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::UserPermission;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use uuid::Uuid;

const TRACES: (&str, &str) = ("/otlp/v1/traces", TABLES[0]);
const LOGS: (&str, &str) = ("/otlp/v1/logs", TABLES[1]);
const METRICS: (&str, &str) = ("/otlp/v1/metrics", TABLES[2]);

fn nanoseconds(at: DateTime<Utc>) -> String {
    at.timestamp_micros().to_string() + "000"
}

/// A session of one question, which an agent of Gemini CLI looks into.
struct Session {
    id: &'static str,
    /// Who is signed in with a Google account.
    person: Option<&'static str>,
    /// The tokens of the prompt of its first call.
    tokens: u64,
    asked: DateTime<Utc>,
}

impl Session {
    fn of(id: &'static str, person: Option<&'static str>, tokens: u64) -> Self {
        Self {
            id,
            person,
            tokens,
            asked: Utc::now() - Duration::minutes(2),
        }
    }

    fn resource(&self) -> Value {
        let own = json!({ "service.name": "gemini-cli", "session.id": self.id });
        json!({ "attributes": key_values(own.as_object().unwrap_or(&Map::new())) })
    }

    /// A span of the session: its number and that of the span around it, its operation, its first
    /// and its last second, and what it says beside them.
    fn span(
        &self,
        trace: &str,
        (id, around, operation, from, to): (u64, u64, &str, i64, i64),
        more: &Value,
    ) -> Value {
        let mut attributes = Map::from_iter([
            ("gen_ai.operation.name".to_string(), json!(operation)),
            ("gen_ai.agent.name".to_string(), json!("gemini-cli")),
            ("gen_ai.conversation.id".to_string(), json!(self.id)),
        ]);
        attributes.extend(more.as_object().cloned().unwrap_or_default());
        json!({
            "traceId": trace,
            "spanId": format!("{id:016x}"),
            "parentSpanId": if around == 0 { String::new() } else { format!("{around:016x}") },
            "name": operation,
            "kind": 1,
            "startTimeUnixNano": nanoseconds(self.asked + Duration::seconds(from)),
            "endTimeUnixNano": nanoseconds(self.asked + Duration::seconds(to)),
            "attributes": key_values(&attributes),
            "status": { "code": 1 },
        })
    }

    /// What Gemini CLI does for one question: it asks the model, which has an agent look; the
    /// agent asks the model too, reads a file, and the model refuses its next call.
    fn spans(&self) -> Value {
        let trace = Uuid::new_v4().simple().to_string();
        let model_call = |input: u64, output: u64| {
            json!({
                "gen_ai.request.model": "gemini-2.5-flash-lite",
                "gen_ai.prompt.name": self.question_id(0),
                "gen_ai.usage.input_tokens": input,
                "gen_ai.usage.output_tokens": output,
            })
        };
        let refused = json!({ "gen_ai.request.model": "gemini-2.5-flash-lite" });
        let tool = |name: &str| json!({ "gen_ai.tool.name": name, "gen_ai.tool.call_id": name });
        let half = self.tokens / 2;
        let mut spans: Vec<Value> = [
            ((1, 0, "user_prompt", 0, 60), json!({})),
            ((2, 1, "llm_call", 1, 5), model_call(self.tokens, 1_000)),
            ((3, 1, "schedule_tool_calls", 5, 40), json!({})),
            ((4, 3, "tool_call", 5, 40), tool("invoke_agent")),
            ((5, 4, "agent_call", 6, 39), json!({})),
            ((6, 5, "llm_call", 7, 8), model_call(half, 500)),
            ((7, 5, "tool_call", 9, 10), tool("read_file")),
            ((8, 5, "llm_call", 11, 12), refused),
        ]
        .iter()
        .map(|(place, more)| self.span(&trace, *place, more))
        .collect();
        spans[7]["status"] = json!({ "code": 2, "message": "Quota exceeded" });
        json!({ "resource": self.resource(), "scopeSpans": [{ "spans": spans }] })
    }

    /// What each call that is made for its question `number` has as the name of its prompt.
    fn question_id(&self, number: usize) -> String {
        format!("{}########{number}", self.id)
    }

    /// The log events of its questions, each asked so many seconds into the session, within the
    /// trace it began or outside of any.
    fn logged_questions(&self, trace: &str, questions: &[(i64, &str)]) -> Value {
        let records: Vec<Value> = questions
            .iter()
            .enumerate()
            .map(|(number, (at, question))| {
                let time = nanoseconds(self.asked + Duration::seconds(*at));
                let length = question.len();
                let attributes = json!({
                    "session.id": self.id,
                    "event.name": "gemini_cli.user_prompt",
                    "prompt_length": length,
                    "prompt_id": self.question_id(number),
                    "prompt": question,
                });
                json!({
                    "timeUnixNano": time,
                    "observedTimeUnixNano": time,
                    "traceId": trace,
                    "body": { "stringValue": format!("User prompt. Length: {length}.") },
                    "attributes": key_values(attributes.as_object().unwrap_or(&Map::new())),
                })
            })
            .collect();
        let logs = json!([{ "logRecords": records }]);
        json!({ "resourceLogs": [{ "resource": self.resource(), "scopeLogs": logs }] })
    }

    /// The tokens it has used so far, as its SDK counts them: since the session began.
    fn token_metric(&self) -> Value {
        let points: Vec<Value> = [("input", self.tokens + self.tokens / 2), ("output", 1_500)]
            .into_iter()
            .map(|(direction, tokens)| {
                let mut attributes = Map::from_iter([
                    ("session.id".to_string(), json!(self.id)),
                    ("installation.id".to_string(), json!("installation-1")),
                    ("gen_ai.token.type".to_string(), json!(direction)),
                    (
                        "gen_ai.operation.name".to_string(),
                        json!("generate_content"),
                    ),
                ]);
                if let Some(person) = self.person {
                    attributes.insert("user.email".to_string(), json!(person));
                }
                json!({
                    "startTimeUnixNano": nanoseconds(self.asked),
                    "timeUnixNano": nanoseconds(self.asked + Duration::seconds(70)),
                    "count": "2",
                    "sum": tokens,
                    "explicitBounds": [],
                    "bucketCounts": ["2"],
                    "attributes": key_values(&attributes),
                })
            })
            .collect();
        json!({
            "resource": self.resource(),
            "scopeMetrics": [{ "metrics": [{
                "name": "gen_ai.client.token.usage",
                "unit": "token",
                "histogram": { "aggregationTemporality": 2, "dataPoints": points },
            }] }],
        })
    }
}

async fn send(ch: &ClickHouseClient, project: Uuid, sessions: &[Session]) -> TestResult {
    let spans: Vec<Value> = sessions.iter().map(Session::spans).collect();
    let sent = send_request(ch, project, TRACES, &json!({ "resourceSpans": spans })).await?;
    assert_eq!(sent, sessions.len() * 8);
    let metrics: Vec<Value> = sessions.iter().map(Session::token_metric).collect();
    let sent = send_request(ch, project, METRICS, &json!({ "resourceMetrics": metrics })).await?;
    assert_eq!(sent, sessions.len() * 2);
    Ok(())
}

/// Somebody who may read the project's traces, and neither its metrics nor its logs.
struct ReadsTraces(Uuid);

#[async_trait]
impl CallerResolver for ReadsTraces {
    async fn resolve_caller(
        &self,
        _request: &Parts,
        _body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError> {
        let project = self.0.to_string();
        let role = "ReadTelemetryServiceTraces";
        Ok(CallerContext {
            tenant_id: Some(project.clone()),
            user_id: Some(Uuid::nil().to_string()),
            permissions: BTreeSet::from([role.to_string()]),
            permission_rows: BTreeMap::from([(project, vec![UserPermission::allow(role)])]),
            ..CallerContext::default()
        })
    }
}

/// Each row of the Usage tab by employee: calls, input and output tokens, and hundredths of a
/// cent.
async fn usage_of_people(router: &Router) -> TestResult<BTreeMap<String, [u64; 4]>> {
    let path = "/telemetry/llm/usage";
    let body = answer_of(router, path, json!({ "dimension": "employee" })).await?;
    Ok(body["groups"]
        .as_array()
        .ok_or("no groups")?
        .iter()
        .map(|row| {
            let count = |key: &str| row[key].as_u64().unwrap_or_default();
            let cost = row["costUsd"].as_f64().unwrap_or_default() * 10_000.0;
            let figures = [
                count("calls"),
                count("inputTokens"),
                count("outputTokens"),
                cost.round() as u64,
            ];
            (row["key"].as_str().unwrap_or("no key").to_string(), figures)
        })
        .collect())
}

#[tokio::test]
async fn a_session_is_one_conversation_with_its_answers_and_its_person_s_spend() -> TestResult {
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let project = Uuid::new_v4();
    send(
        &ch,
        project,
        &[
            Session::of("session-1", Some("ann@example.com"), 1_000_000),
            Session::of("session-2", Some("bob@example.com"), 2_000_000),
            // With an API key nobody is signed in.
            Session::of("session-3", None, 4_000_000),
        ],
    )
    .await?;
    let router = router_of(ch.clone(), project);

    let path = "/telemetry/llm/conversations";
    let body = answer_of(&router, path, json!({ "includeSummary": true })).await?;
    let mut found: Vec<(&str, [Option<u64>; 4])> = body["conversations"]
        .as_array()
        .ok_or("no list")?
        .iter()
        .map(|row| {
            let figures = ["callCount", "answerCount", "slowestAnswerMs", "inputTokens"];
            let id = row["conversationId"].as_str().unwrap_or("no id");
            (id, figures.map(|key| row[key].as_u64()))
        })
        .collect();
    found.sort();
    let expected = |tokens: u64| [Some(8), Some(3), Some(4_000), Some(tokens)];
    assert_eq!(
        found,
        [
            ("session-1", expected(1_500_000)),
            ("session-2", expected(3_000_000)),
            ("session-3", expected(6_000_000)),
        ]
    );
    assert_eq!(body["summary"]["answerCount"], 9);
    assert_eq!(body["summary"]["medianAnswerMs"], 1_000);

    let failed_answers = json!({ "issues": ["failed"], "lastXSecondsOfCalls": 900 });
    let body = answer_of(&router, "/telemetry/llm/answer-stats", failed_answers).await?;
    assert_eq!(
        (&body["answerCount"], &body["badAnswerCount"]),
        (&json!(9), &json!(3))
    );

    // A million tokens cost ten cents, and a million of the answers' forty.
    let row = |key: &str, figures: [u64; 4]| (key.to_string(), figures);
    let expected = BTreeMap::from([
        row("ann@example.com", [8, 1_500_000, 1_500, 1_506]),
        row("bob@example.com", [8, 3_000_000, 1_500, 3_006]),
        row("", [8, 6_000_000, 1_500, 6_006]),
    ]);
    assert_eq!(usage_of_people(&router).await?, expected);

    // Who may not read metrics is not told whom they name.
    let state = AnalyticsApiState::new(ch, Arc::new(ReadsTraces(project)));
    let router = analytics_router(Arc::new(state));
    let expected = BTreeMap::from([row("", [24, 10_500_000, 4_500, 10_518])]);
    assert_eq!(usage_of_people(&router).await?, expected);
    Ok(())
}

/// What Gemini CLI sends of a value once the prompts are on: its JSON, or 10,000 characters of it.
fn sent(value: &Value) -> String {
    let whole = value.to_string();
    let length = whole.len();
    match whole.char_indices().nth(10_000) {
        Some((end, _)) => format!("{}...[TRUNCATED: original length {length}]", &whole[..end]),
        None => whole,
    }
}

fn said(role: &str, parts: &Value) -> Value {
    json!({ "role": role, "parts": parts })
}

/// A session with the prompts on: a question, for which the model has a file read that is longer
/// than what Gemini CLI sends of a chat, and another question.
fn session_with_prompts(session: &Session) -> Value {
    let poem = "A line of the poem. ".repeat(520);
    // Where the model asks for the file, and where it is read, the tool's name is in the id.
    let asked = |id: &str| json!({ "id": id, "name": "read_file", "args": { "path": "poem.txt" } });
    let read = |id: &str| json!({ "id": id, "name": "read_file", "response": { "output": poem } });
    let long_id = "read_file__call-1";
    let request = json!({ "callId": long_id, "name": "read_file", "args": { "path": "poem.txt" } });
    let run = json!({
        "status": "success",
        "request": request,
        "response": {
            "callId": long_id,
            "responseParts": [{ "functionResponse": read(long_id) }],
        },
    });
    let model_call = |question: usize, history: &[Value], pieces: Value| {
        let answer: Value = pieces
            .as_array()
            .into_iter()
            .flatten()
            .map(|part| said("model", &json!([part])))
            .chain([Value::Null])
            .collect();
        json!({
            "gen_ai.request.model": "gemini-2.5-flash-lite",
            "gen_ai.prompt.name": session.question_id(question),
            "gen_ai.system_instructions": json!("Be brief.\nBe kind.").to_string(),
            "gen_ai.input.messages": sent(&json!(history)),
            "gen_ai.output.messages": sent(&answer),
        })
    };
    let chat = [
        said(
            "user",
            &json!([{ "text": "Today is Friday." }, { "text": "What is \"poem.txt\" about?" }]),
        ),
        said(
            "model",
            &json!([{ "text": "Let me read it." }, { "functionCall": asked("call-1") }]),
        ),
        said("user", &json!([{ "functionResponse": read("call-1") }])),
        said("model", &json!([{ "text": "It is about the sea." }])),
        said("user", &json!([{ "text": "Who wrote it?" }])),
    ];
    let first = model_call(
        0,
        &chat[..1],
        json!([
            { "text": "I have ", "thought": true },
            { "text": "to read it.", "thought": true },
            { "text": "Let me " },
            { "text": "read it." },
            { "functionCall": asked(long_id) },
            { "text": "" },
        ]),
    );
    let second = model_call(
        0,
        &chat[..3],
        json!([{ "text": "It is about" }, { "text": " " }, { "text": "the sea." }]),
    );
    let third = model_call(
        1,
        &chat,
        json!([{ "text": "It does " }, { "text": "not say." }]),
    );
    let scheduled = json!({
        "gen_ai.input.messages": sent(&json!([request])),
        "gen_ai.output.messages": sent(&json!([run])),
    });
    let tool = json!({
        "gen_ai.tool.name": "read_file",
        "gen_ai.tool.call_id": long_id,
        "gen_ai.input.messages": sent(&request),
        "gen_ai.output.messages": sent(&run),
    });
    let nothing = json!({});
    let traces = [Uuid::new_v4(), Uuid::new_v4()].map(|trace| trace.simple().to_string());
    let spans: Vec<Value> = [
        (0, (1, 0, "user_prompt", 0, 20), &nothing),
        (0, (2, 1, "system_prompt", 0, 1), &nothing),
        (0, (3, 1, "llm_call", 1, 5), &first),
        (0, (4, 1, "schedule_tool_calls", 5, 7), &scheduled),
        (0, (5, 4, "tool_call", 5, 7), &tool),
        (0, (6, 1, "llm_call", 8, 12), &second),
        (1, (7, 0, "user_prompt", 30, 40), &nothing),
        (1, (8, 7, "llm_call", 31, 35), &third),
    ]
    .into_iter()
    .map(|(trace, place, more)| session.span(&traces[trace], place, more))
    .collect();
    json!({ "resource": session.resource(), "scopeSpans": [{ "spans": spans }] })
}

/// Each step of a conversation: its type, what it says or the tool it is of, and whether its end
/// is missing.
fn steps_of(conversation: &Value) -> Vec<(&str, &str, Option<bool>)> {
    let steps = conversation["transcript"]["steps"].as_array();
    steps
        .into_iter()
        .flatten()
        .map(|step| {
            let [kind, tool, text] =
                ["type", "toolName", "text"].map(|key| step[key].as_str().unwrap_or_default());
            let says = if tool.is_empty() { text } else { tool };
            (kind, says, step["cutOff"].as_bool())
        })
        .collect()
}

#[tokio::test]
async fn a_session_with_its_prompts_on_reads_as_the_chat_it_was() -> TestResult {
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let project = Uuid::new_v4();
    let session = Session::of("session-4", None, 0);
    let spans = json!({ "resourceSpans": [session_with_prompts(&session)] });
    assert_eq!(send_request(&ch, project, TRACES, &spans).await?, 8);

    let path = "/telemetry/llm/conversation";
    let body = answer_of(
        &router_of(ch, project),
        path,
        json!({ "key": "c:session-4" }),
    )
    .await?;
    let question = "Today is Friday.\n\nWhat is \"poem.txt\" about?";
    assert_eq!(
        steps_of(&body),
        [
            ("user", question, Some(false)),
            ("assistant", "Let me read it.", Some(false)),
            ("tool_call", "read_file", Some(false)),
            ("tool_result", "read_file", Some(true)),
            ("history_cut_off", "", Some(false)),
            ("assistant", "It is about the sea.", Some(false)),
            // The next question is in the part of the chat that was not sent.
            ("history_cut_off", "", Some(false)),
            ("assistant", "It does not say.", Some(false)),
        ]
    );
    let steps = &body["transcript"]["steps"];
    assert_eq!(steps[1]["reasoning"], "I have to read it.");
    let result = steps[3]["text"].as_str().unwrap_or_default();
    assert!(result.contains("A line of the poem. A line") && !result.contains("TRUNCATED"));
    assert_eq!(body["transcript"]["instructions"], "Be brief.\nBe kind.");
    Ok(())
}

#[tokio::test]
async fn a_question_that_only_the_log_has_is_shown_to_who_may_read_the_log() -> TestResult {
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let project = Uuid::new_v4();
    let session = Session::of("session-4", None, 0);
    let spans = json!({ "resourceSpans": [session_with_prompts(&session)] });
    assert_eq!(send_request(&ch, project, TRACES, &spans).await?, 8);
    let questions = [(0, "What is \"poem.txt\" about?"), (30, "Who wrote it?")];
    let logs = session.logged_questions("", &questions);
    assert_eq!(send_request(&ch, project, LOGS, &logs).await?, 2);

    let path = "/telemetry/llm/conversation";
    let about = json!({ "key": "c:session-4" });
    let body = answer_of(&router_of(ch.clone(), project), path, about.clone()).await?;
    assert_eq!(
        steps_of(&body),
        [
            (
                "user",
                "Today is Friday.\n\nWhat is \"poem.txt\" about?",
                Some(false)
            ),
            ("assistant", "Let me read it.", Some(false)),
            ("tool_call", "read_file", Some(false)),
            ("tool_result", "read_file", Some(true)),
            ("assistant", "It is about the sea.", Some(false)),
            ("user", "Who wrote it?", Some(false)),
            ("assistant", "It does not say.", Some(false)),
        ]
    );

    let state = AnalyticsApiState::new(ch, Arc::new(ReadsTraces(project)));
    let body = answer_of(&analytics_router(Arc::new(state)), path, about).await?;
    assert_eq!(
        steps_of(&body)[4..],
        [
            ("history_cut_off", "", Some(false)),
            ("assistant", "It is about the sea.", Some(false)),
            ("history_cut_off", "", Some(false)),
            ("assistant", "It does not say.", Some(false)),
        ]
    );
    Ok(())
}

/// The payloads are on the spans only where `traces` is on, and the questions in the log without.
#[tokio::test]
async fn a_session_that_sends_no_chat_goes_by_the_questions_in_its_log() -> TestResult {
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let project = Uuid::new_v4();
    let session = Session::of("session-7", None, 0);
    let trace = Uuid::new_v4().simple().to_string();
    let call = json!({
        "gen_ai.request.model": "gemini-2.5-flash-lite",
        "gen_ai.prompt.name": session.question_id(0),
    });
    let spans = [
        session.span(&trace, (1, 0, "user_prompt", 0, 20), &json!({})),
        session.span(&trace, (2, 1, "llm_call", 1, 5), &call),
    ];
    let spans = json!([{ "resource": session.resource(), "scopeSpans": [{ "spans": spans }] }]);
    let spans = json!({ "resourceSpans": spans });
    assert_eq!(send_request(&ch, project, TRACES, &spans).await?, 2);
    let question = "Which test fails?";
    let logs = session.logged_questions(&trace, &[(0, question)]);
    assert_eq!(send_request(&ch, project, LOGS, &logs).await?, 1);

    let router = router_of(ch, project);
    let body = answer_of(&router, "/telemetry/llm/conversations", json!({})).await?;
    assert_eq!(body["conversations"][0]["title"], question);
    let about = json!({ "key": "c:session-7" });
    let body = answer_of(&router, "/telemetry/llm/conversation", about).await?;
    assert_eq!(
        steps_of(&body),
        [
            ("user", question, Some(false)),
            ("silent_answer", "", Some(false)),
        ]
    );
    assert_eq!(body["transcript"]["contentRecorded"], true);
    Ok(())
}

/// A session of one question, with what Gemini CLI puts before the first one.
fn session_that_asks((id, question): (&'static str, &str)) -> Value {
    let session = Session::of(id, None, 0);
    let context = "<session_context>\n\
                   This is the Gemini CLI. We are setting up the context for our chat.\n\
                   Today's date is Friday, December 25, 2026.\n\
                   </session_context>";
    let first = said("user", &json!([{ "text": context }, { "text": question }]));
    let asked = json!({
        "gen_ai.request.model": "gemini-2.5-flash-lite",
        "gen_ai.input.messages": sent(&json!([first])),
    });
    let trace = Uuid::new_v4().simple().to_string();
    let spans = [
        session.span(&trace, (1, 0, "user_prompt", 0, 20), &json!({})),
        session.span(&trace, (2, 1, "llm_call", 1, 5), &asked),
    ];
    json!({ "resource": session.resource(), "scopeSpans": [{ "spans": spans }] })
}

#[tokio::test]
async fn a_session_is_listed_under_its_question_and_found_by_it() -> TestResult {
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let project = Uuid::new_v4();
    let questions = [
        ("session-5", "What is in \"docs\"?"),
        ("session-6", "Which test fails?"),
    ];
    let spans = json!({ "resourceSpans": questions.map(session_that_asks) });
    assert_eq!(send_request(&ch, project, TRACES, &spans).await?, 4);
    let router = router_of(ch, project);

    let path = "/telemetry/llm/conversations";
    for (search, expected) in [
        ("", &questions[..]),
        ("docs", &questions[..1]),
        ("which test", &questions[1..]),
        ("setting up the context", &[]),
    ] {
        let body = answer_of(&router, path, json!({ "search": search })).await?;
        let list = body["conversations"].as_array().ok_or("no list")?;
        let mut found: Vec<(&str, &str)> = list
            .iter()
            .map(|row| {
                let [id, title] =
                    ["conversationId", "title"].map(|key| row[key].as_str().unwrap_or("nothing"));
                (id, title)
            })
            .collect();
        found.sort();
        assert_eq!(found, expected, "{search}");
    }

    let path = "/telemetry/llm/conversation";
    let body = answer_of(&router, path, json!({ "key": "c:session-5" })).await?;
    let first = &body["transcript"]["steps"][0];
    assert_eq!(
        (&first["type"], &first["text"]),
        (&json!("user"), &json!(questions[0].1))
    );
    let context = first["context"].as_str().unwrap_or_default();
    assert!(context.contains("Today's date is Friday"), "{first}");
    Ok(())
}
