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

    /// What Gemini CLI does for one question: it asks the model, which has an agent look; the
    /// agent asks the model too, reads a file, and the model refuses its next call.
    fn spans(&self) -> Value {
        let trace = Uuid::new_v4().simple().to_string();
        let model_call = |input: u64, output: u64| {
            json!({
                "gen_ai.request.model": "gemini-2.5-flash-lite",
                "gen_ai.prompt.name": format!("{}########0", self.id),
                "gen_ai.usage.input_tokens": input,
                "gen_ai.usage.output_tokens": output,
            })
        };
        let refused = json!({ "gen_ai.request.model": "gemini-2.5-flash-lite" });
        let tool = |name: &str| json!({ "gen_ai.tool.name": name, "gen_ai.tool.call_id": name });
        let half = self.tokens / 2;
        // Each span's place, the span around it, its operation and its first and last second.
        let spans: Vec<Value> = [
            (1, 0, "user_prompt", 0, 60, json!({})),
            (2, 1, "llm_call", 1, 5, model_call(self.tokens, 1_000)),
            (3, 1, "schedule_tool_calls", 5, 40, json!({})),
            (4, 3, "tool_call", 5, 40, tool("invoke_agent")),
            (5, 4, "agent_call", 6, 39, json!({})),
            (6, 5, "llm_call", 7, 8, model_call(half, 500)),
            (7, 5, "tool_call", 9, 10, tool("read_file")),
            (8, 5, "llm_call", 11, 12, refused),
        ]
        .into_iter()
        .map(|(id, around, operation, from, to, more)| {
            let mut attributes = Map::from_iter([
                ("gen_ai.operation.name".to_string(), json!(operation)),
                ("gen_ai.agent.name".to_string(), json!("gemini-cli")),
                ("gen_ai.conversation.id".to_string(), json!(self.id)),
            ]);
            attributes.extend(more.as_object().cloned().unwrap_or_default());
            let failed = id == 8;
            json!({
                "traceId": trace,
                "spanId": format!("{id:016x}"),
                "parentSpanId": if around == 0 { String::new() } else { format!("{around:016x}") },
                "name": operation,
                "kind": 1,
                "startTimeUnixNano": nanoseconds(self.asked + Duration::seconds(from)),
                "endTimeUnixNano": nanoseconds(self.asked + Duration::seconds(to)),
                "attributes": key_values(&attributes),
                "status": if failed {
                    json!({ "code": 2, "message": "Quota exceeded" })
                } else {
                    json!({ "code": 1 })
                },
            })
        })
        .collect();
        json!({ "resource": self.resource(), "scopeSpans": [{ "spans": spans }] })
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

/// Somebody who may read the project's traces and not its metrics.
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
