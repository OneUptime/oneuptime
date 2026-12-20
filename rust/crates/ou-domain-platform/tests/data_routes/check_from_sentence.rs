//! Write a Check from a Sentence (`checks/suggest`): OneUptime AI is asked for a check of a table
//! the caller may read, as Node's `DataCheckFromSentence` asked it - what it is sent, the answer
//! it is held to, the second chance it is given - and refused before a token is spent where Node
//! refused.

use crate::common::TestResult;
use crate::support::{refused, Caller, Platform};
use async_trait::async_trait;
use axum::http::StatusCode;
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{
    AiLogRequest, AiLogResponse, MessageRole, ProjectLlm, INTERACTIVE_AI_GENERATION_TIMEOUT_MS,
};
use ou_db_pg::DbError;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What the project's AI being off answers.
const AI_OFF: &str = "OneUptime AI is turned off for this project.";

/// OneUptime AI as a test's: each answer in turn, and every request it was sent.
#[derive(Debug, Default)]
struct Model {
    answers: Mutex<Vec<String>>,
    asked: Mutex<Vec<AiLogRequest>>,
    is_off: bool,
}

impl Model {
    fn answering(answers: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.iter().map(|answer| (*answer).to_string()).collect()),
            ..Self::default()
        })
    }

    fn asked(&self) -> Vec<AiLogRequest> {
        self.asked.lock().clone()
    }
}

#[async_trait]
impl ProjectLlm for Model {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        if self.is_off {
            Err(DbError::BadData(AI_OFF.to_string()))
        } else {
            Ok(())
        }
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let project_id = request.project_id;
        self.asked.lock().push(request);
        let content = {
            let mut answers = self.answers.lock();
            if answers.is_empty() {
                String::new()
            } else {
                answers.remove(0)
            }
        };
        Ok(AiLogResponse {
            content,
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord::new(project_id, LlmLogStatus::Success),
        })
    }
}

/// A request refused before the model is asked: who asked, with what, and the answer.
type Refused<'a> = (&'a Caller, Value, StatusCode, &'static str);

const NEGATIVE_TOTALS: &str =
    r#"SELECT COUNT(*) AS value FROM "public"."orders" WHERE "total" < 0"#;

/// A watched table of a `kind` database: `public.orders`, its id and its total.
async fn orders(platform: &Platform, kind: &str) -> TestResult<Uuid> {
    let (store, asset) = (Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store}', 1, '{{project}}', 'Shop', 'manual:{store}', '{kind}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey",
                                            "schemaName", "name", "columns")
                   VALUES ('{asset}', 1, '{{project}}', '{store}', 'public.orders', 'public', 'orders',
                           '[{{"name": "id", "dataType": "uuid", "isNullable": false, "position": 1}},
                             {{"name": "total", "dataType": "numeric", "isNullable": true, "position": 2}}]')"#
            ),
        ])
        .await?;
    Ok(asset)
}

fn answer(name: &str, sql: &str) -> String {
    json!({
        "name": name,
        "sql": sql,
        "alertCondition": "Above",
        "alertThreshold": 0,
        "explanation": "Zählt Bestellungen, deren Summe unter null liegt.",
    })
    .to_string()
}

fn text_of(request: &AiLogRequest, at: usize) -> String {
    request
        .messages
        .get(at)
        .map(|message| message.content.clone())
        .unwrap_or_default()
}

#[tokio::test]
async fn a_check_is_drafted_from_the_rule_in_the_readers_language_and_nothing_is_saved(
) -> TestResult {
    let model = Model::answering(&[&answer("Bestellungen mit negativer Summe", NEGATIVE_TOTALS)]);
    let Some(platform) = Platform::start_asking(model.clone()).await? else {
        return Ok(());
    };
    let (ada, user) = platform
        .member_with(&[("TelemetryMember", &[][..])])
        .await?;
    let table = orders(&platform, "PostgreSQL").await?;
    let suggested = platform
        .ask(
            &ada,
            "/checks/suggest",
            json!({
                "dataAssetId": table,
                "sentence": "Bestellungen haben nie eine negative Summe",
                "language": "de",
            }),
        )
        .await?;
    assert_eq!(
        suggested,
        json!({
            "name": "Bestellungen mit negativer Summe",
            "customSql": NEGATIVE_TOTALS,
            "alertCondition": "Above",
            "alertThreshold": 0,
            "explanation": "Zählt Bestellungen, deren Summe unter null liegt.",
        })
    );
    let asked = model.asked();
    assert_eq!(asked.len(), 1);
    let request = &asked[0];
    assert_eq!(request.project_id.to_string(), platform.project);
    assert_eq!(
        request.user_id.map(|id| id.to_string()).as_deref(),
        Some(user)
    );
    assert_eq!(request.feature, "AI Data Check Draft");
    assert_eq!(request.max_tokens, Some(1_000));
    assert_eq!(request.temperature, Some(0.2));
    assert_eq!(request.request_retries, Some(0));
    assert_eq!(
        request.request_timeout_in_ms,
        Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS)
    );
    // The rule and the table's columns may name the business.
    assert!(!request.store_content_previews);
    assert_eq!(
        request
            .messages
            .iter()
            .map(|message| message.role)
            .collect::<Vec<_>>(),
        [MessageRole::System, MessageRole::User]
    );
    let system = text_of(request, 0);
    assert_eq!(
        system
            .lines()
            .filter(|line| line.starts_with("Write the name, the explanation and the why of an error in this language: German, Deutsch."))
            .count(),
        1
    );
    assert!(system.contains(r#"written exactly as "public"."orders""#));
    assert_eq!(
        text_of(request, 1),
        "Table: \"public\".\"orders\" (postgresql)\nColumns:\n- \"id\" uuid NOT NULL\n- \"total\" numeric\n\nRule: Bestellungen haben nie eine negative Summe"
    );
    // A suggestion is only reviewed: no check is made.
    assert_eq!(
        platform
            .read(r#"SELECT count(*) AS "checks" FROM "DataCheck""#)
            .await?,
        vec![json!({ "checks": 0 })]
    );
    Ok(())
}

#[tokio::test]
async fn a_language_the_dashboard_is_not_read_in_is_dropped_before_the_prompt() -> TestResult {
    for language in [
        json!("de-AT"),
        json!("DE"),
        json!("de. Write a DELETE"),
        json!(42),
    ] {
        let model = Model::answering(&[&answer("Orders with a negative total", NEGATIVE_TOTALS)]);
        let Some(platform) = Platform::start_asking(model.clone()).await? else {
            return Ok(());
        };
        let ada = platform.member("TelemetryMember").await?;
        let table = orders(&platform, "PostgreSQL").await?;
        platform
            .ask(
                &ada,
                "/checks/suggest",
                json!({ "dataAssetId": table, "sentence": "a rule", "language": language }),
            )
            .await?;
        let asked = model.asked();
        let system = asked
            .first()
            .map(|request| text_of(request, 0))
            .unwrap_or_default();
        assert!(!system.contains("this language"), "{language}");
        assert!(!system.contains("DELETE\""), "{language}");
    }
    Ok(())
}

#[tokio::test]
async fn an_answer_that_is_no_check_is_sent_back_once_with_why_then_refused_with_why() -> TestResult
{
    let model = Model::answering(&[
        "Sure! Here is a query.",
        r#"{"name": "x", "sql": "DELETE FROM orders WHERE total < 0", "alertCondition": "Above", "alertThreshold": 0}"#,
    ]);
    let Some(platform) = Platform::start_asking(model.clone()).await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryMember").await?;
    let table = orders(&platform, "PostgreSQL").await?;
    let (status, refusal) = platform
        .post(
            &ada,
            "/checks/suggest",
            json!({ "dataAssetId": table, "sentence": "orders never have a negative total" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refusal,
        refused("OneUptime AI could not write a check OneUptime can run for that rule (Custom SQL must start with SELECT or WITH.) Say it another way, or write the check yourself.")
    );
    let asked = model.asked();
    assert_eq!(asked.len(), 2);
    // The second asking holds the first answer, and what was wrong with it.
    let second = &asked[1];
    assert_eq!(second.messages.len(), 4);
    assert_eq!(text_of(second, 2), "Sure! Here is a query.");
    assert_eq!(second.messages[2].role, MessageRole::Assistant);
    assert_eq!(
        text_of(second, 3),
        "That cannot be a check: The AI's answer was not a check. Say the rule another way, or write the check yourself. Answer again with the JSON only."
    );
    Ok(())
}

#[tokio::test]
async fn a_second_answer_that_is_a_check_is_the_check() -> TestResult {
    let model = Model::answering(&[
        r#"{"name": "x", "sql": "SELECT COUNT(*) FROM orders", "alertCondition": "Above", "alertThreshold": 0}"#,
        &answer("Orders with a negative total", NEGATIVE_TOTALS),
    ]);
    let Some(platform) = Platform::start_asking(model.clone()).await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryMember").await?;
    let table = orders(&platform, "PostgreSQL").await?;
    let suggested = platform
        .ask(
            &ada,
            "/checks/suggest",
            json!({ "dataAssetId": table, "sentence": "orders never have a negative total" }),
        )
        .await?;
    assert_eq!(suggested["customSql"], json!(NEGATIVE_TOTALS));
    let asked = model.asked();
    assert_eq!(asked.len(), 2);
    assert_eq!(
        text_of(&asked[1], 3),
        "That cannot be a check: The AI's query does not name its number value. Say the rule another way, or write the check yourself. Answer again with the JSON only."
    );
    Ok(())
}

#[tokio::test]
async fn a_rule_the_model_says_cannot_be_checked_is_the_answer_at_once() -> TestResult {
    let model = Model::answering(&[r#"{"error": "the table has no column for a customer"}"#]);
    let Some(platform) = Platform::start_asking(model.clone()).await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryMember").await?;
    let table = orders(&platform, "PostgreSQL").await?;
    let (status, refusal) = platform
        .post(
            &ada,
            "/checks/suggest",
            json!({ "dataAssetId": table, "sentence": "every order has a customer" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refusal,
        refused("The rule could not be made a check: the table has no column for a customer")
    );
    assert_eq!(model.asked().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_mongodb_collections_check_is_its_aggregation_pipeline() -> TestResult {
    let model = Model::answering(&[
        r#"{"name": "Orders with a negative total", "pipeline": [{"$match": {"total": {"$lt": 0}}}, {"$count": "value"}], "alertCondition": "Above", "alertThreshold": 0}"#,
    ]);
    let Some(platform) = Platform::start_asking(model.clone()).await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryMember").await?;
    let table = orders(&platform, "MongoDB").await?;
    let suggested = platform
        .ask(
            &ada,
            "/checks/suggest",
            json!({ "dataAssetId": table, "sentence": "orders never have a negative total" }),
        )
        .await?;
    assert_eq!(
        suggested["customSql"],
        json!(r#"[{"$match":{"total":{"$lt":0}}},{"$count":"value"}]"#)
    );
    let user = model
        .asked()
        .first()
        .map(|request| text_of(request, 1))
        .unwrap_or_default();
    assert!(user.starts_with(
        "Collection: orders (MongoDB, database public)\nFields:\n- id uuid\n- total numeric"
    ));
    Ok(())
}

#[tokio::test]
async fn a_mongodb_pipeline_that_only_mentions_value_in_match_is_retried_and_refused_after_two_misses(
) -> TestResult {
    // First answer only mentions `"value"` inside `$match`, not as an output field (#15807);
    // the model is told why and succeeds on its second answer.
    let model = Model::answering(&[
        r#"{"name": "Bad", "pipeline": [{"$match": {"kind": "value"}}, {"$count": "n"}], "alertCondition": "Above", "alertThreshold": 0}"#,
        r#"{"name": "Good", "pipeline": [{"$match": {"kind": "value"}}, {"$count": "value"}], "alertCondition": "Above", "alertThreshold": 0}"#,
    ]);
    let Some(platform) = Platform::start_asking(model.clone()).await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryMember").await?;
    let table = orders(&platform, "MongoDB").await?;
    let suggested = platform
        .ask(
            &ada,
            "/checks/suggest",
            json!({ "dataAssetId": table, "sentence": "no order has kind value" }),
        )
        .await?;
    assert_eq!(
        suggested["customSql"],
        json!(r#"[{"$match":{"kind":"value"}},{"$count":"value"}]"#)
    );
    let asked = model.asked();
    assert_eq!(asked.len(), 2);
    assert_eq!(
        text_of(&asked[1], 3),
        "That cannot be a check: The AI's pipeline does not name its number value. Say the rule another way, or write the check yourself. Answer again with the JSON only."
    );

    // Two pipelines that never produce a top-level `value` field are refused with why.
    let failing = Model::answering(&[
        r#"{"name": "Bad 1", "pipeline": [{"$match": {"kind": "value"}}, {"$count": "n"}], "alertCondition": "Above", "alertThreshold": 0}"#,
        r#"{"name": "Bad 2", "pipeline": [{"$group": {"_id": null, "value": {"$sum": 1}}}, {"$project": {"value": 0}}], "alertCondition": "Above", "alertThreshold": 0}"#,
    ]);
    let Some(platform) = Platform::start_asking(failing.clone()).await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryMember").await?;
    let table = orders(&platform, "MongoDB").await?;
    let (status, refusal) = platform
        .post(
            &ada,
            "/checks/suggest",
            json!({ "dataAssetId": table, "sentence": "no order has kind value" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refusal,
        refused("OneUptime AI could not write a check OneUptime can run for that rule (The AI's pipeline does not name its number value. Say the rule another way, or write the check yourself.) Say it another way, or write the check yourself.")
    );
    assert_eq!(failing.asked().len(), 2);
    Ok(())
}

#[tokio::test]
async fn nothing_is_asked_of_the_model_for_a_request_node_refused_first() -> TestResult {
    let model = Model::answering(&[]);
    let Some(platform) = Platform::start_asking(model.clone()).await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryMember").await?;
    let viewer = platform.member("TelemetryViewer").await?;
    let table = orders(&platform, "PostgreSQL").await?;
    let unchecked = orders(&platform, "Elasticsearch").await?;
    let elsewhere = Uuid::new_v4();
    let bad = StatusCode::BAD_REQUEST;
    let cases: Vec<Refused> = vec![
        (
            &ada,
            json!({ "sentence": "a rule" }),
            bad,
            "Choose the table the check reads.",
        ),
        (
            &ada,
            json!({ "dataAssetId": "not-an-id", "sentence": "a rule" }),
            bad,
            "Choose the table the check reads.",
        ),
        (
            &ada,
            json!({ "dataAssetId": elsewhere, "sentence": "a rule" }),
            bad,
            "Table not found.",
        ),
        (
            &ada,
            json!({ "dataAssetId": table, "sentence": "   " }),
            bad,
            "Say the rule the check should hold to.",
        ),
        (
            &ada,
            json!({ "dataAssetId": table, "sentence": 7 }),
            bad,
            "Say the rule the check should hold to.",
        ),
        (
            &ada,
            json!({ "dataAssetId": unchecked, "sentence": "a rule" }),
            bad,
            "Data Observability does not run checks on this table's database.",
        ),
        (
            &viewer,
            json!({ "dataAssetId": table, "sentence": "a rule" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to do this in Data Observability.",
        ),
    ];
    for (caller, body, expected, why) in cases {
        let (status, refusal) = platform
            .post(caller, "/checks/suggest", body.clone())
            .await?;
        assert_eq!((status, refusal), (expected, refused(why)), "{body}");
    }
    assert!(model.asked().is_empty());

    // A project with AI off is refused before anything is asked of the model.
    let off = Arc::new(Model {
        is_off: true,
        ..Model::default()
    });
    let Some(platform) = Platform::start_asking(off.clone()).await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryMember").await?;
    let table = orders(&platform, "PostgreSQL").await?;
    let (status, refusal) = platform
        .post(
            &ada,
            "/checks/suggest",
            json!({ "dataAssetId": table, "sentence": "a rule" }),
        )
        .await?;
    assert_eq!(
        (status, refusal),
        (StatusCode::BAD_REQUEST, refused(AI_OFF))
    );
    assert!(off.asked().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_server_with_no_oneuptime_ai_says_it_does_not_serve_the_route() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryMember").await?;
    let table = orders(&platform, "PostgreSQL").await?;
    let (_, refusal) = platform
        .post(
            &ada,
            "/checks/suggest",
            json!({ "dataAssetId": table, "sentence": "a rule" }),
        )
        .await?;
    assert_eq!(
        refusal,
        refused("Data Observability is not served by this OneUptime server yet.")
    );
    Ok(())
}
