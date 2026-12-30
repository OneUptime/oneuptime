//! Node's `PullRequestLeakReview.test.ts` at `9d77202ce4e`: handed the points OneUptime's rules
//! found and the diff of their files - never what production knows of a point - and held to
//! them: it keeps, words and orders the points, may leave out one the check does not fail on, and
//! adds none.

use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse};
use ou_db_pg::DbError;
use parking_lot::Mutex;
use serde_json::{json, Value};
use uuid::Uuid;

use super::*;

const SIGNUP_PATCH: &str = "@@ -10,2 +10,3 @@\n export async function signup(customer: Customer): Promise<void> {\n+  logger.info(\"signup\", { email: customer.email });\n   await customers.create(customer);";

const BUCKET_PATCH: &str = "@@ -0,0 +1,4 @@\n+resource \"aws_s3_bucket\" \"exports\" {\n+  bucket = \"acme-exports\"\n+  acl    = \"public-read\"\n+}";

fn files() -> Vec<LeakFile> {
    vec![
        LeakFile {
            path: "services/checkout/src/signup.ts".to_string(),
            patch: Some(SIGNUP_PATCH.to_string()),
        },
        LeakFile {
            path: "infra/s3.tf".to_string(),
            patch: Some(BUCKET_PATCH.to_string()),
        },
        LeakFile {
            path: "README.md".to_string(),
            patch: Some("@@ -1 +1 @@\n+Unrelated words".to_string()),
        },
    ]
}

/// What production knows of the points: never in what the model is sent.
const PRODUCTION_ONLY: [&str; 6] = [
    "checkout-api",
    "attributes.user.email",
    "Mask checkout emails",
    "acme-card-exports-prod",
    "Card number",
    "Restricted",
];

fn point(value: Value) -> ProductionReviewLeakJson {
    serde_json::from_value(value).unwrap_or_default()
}

fn with(mut base: Value, change: Value) -> Value {
    if let (Some(base), Value::Object(change)) = (base.as_object_mut(), change) {
        base.extend(change);
    }
    base
}

fn email_json() -> Value {
    json!({
        "key": "email-key",
        "kind": "Telemetry",
        "checkId": "sensitive-data-in-telemetry",
        "sink": "Log",
        "path": "services/checkout/src/signup.ts",
        "line": 11,
        "subject": "email",
        "where": "logger.info",
        "dataTypeIds": ["email-address"],
        "dataTypeNames": ["Email address"],
        "sensitivity": "Confidential",
        "severity": "High",
        "isBlocking": false,
        "failsCheck": false,
        "text": "Writes an email address to a log: `email`, in `logger.info`.",
        "fix": "Leave `email` out, or write a hash of it when you need to tell values apart.",
        "isAiWorded": false,
        "production": {
            "heldBefore": [{
                "serviceId": "s1",
                "serviceName": "checkout-api",
                "storeKind": "Logs",
                "location": "attributes.user.email",
                "dataTypeName": "Email address",
                "lastSeenAt": "2026-11-20T10:00:00.000Z",
            }],
            "maskedAtIngestBy": "Mask checkout emails",
        },
    })
}

fn email_point(change: Value) -> ProductionReviewLeakJson {
    point(with(email_json(), change))
}

fn bucket_point(change: Value) -> ProductionReviewLeakJson {
    point(with(
        json!({
            "key": "bucket-key",
            "kind": "Infrastructure",
            "checkId": "public-read",
            "path": "infra/s3.tf",
            "line": 3,
            "subject": "acl",
            "where": "aws_s3_bucket.exports",
            "value": "\"public-read\"",
            "dataTypeIds": [],
            "dataTypeNames": [],
            // The diff's own: a known store's sensitivity is production's.
            "sensitivity": "Confidential",
            "severity": "Critical",
            "isBlocking": true,
            "failsCheck": true,
            "text": "Sets `acl` to `\"public-read\"` on `aws_s3_bucket.exports` in Terraform, which makes the store readable by anyone on the internet.",
            "fix": "Set `acl` to `\"private\"`.",
            "isAiWorded": false,
            "production": {
                "store": {
                    "dataStoreId": "store-1",
                    "name": "acme-card-exports-prod",
                    "sensitivity": "Restricted",
                    "dataTypeNames": ["Card number"],
                },
            },
        }),
        change,
    ))
}

fn section(
    points: Vec<ProductionReviewLeakJson>,
    dropped_count: u64,
) -> ProductionReviewSensitiveDataJson {
    ProductionReviewSensitiveDataJson {
        points,
        more_count: 0,
        dropped_count,
        is_fail_on: true,
        is_ai_read: false,
        ..ProductionReviewSensitiveDataJson::default()
    }
}

fn prompt_of(points: &[ProductionReviewLeakJson]) -> Prompt {
    build_prompt("Export cards for finance", points, &files(), true)
}

fn text_of_prompt(prompt: &Prompt) -> String {
    prompt
        .messages()
        .iter()
        .map(|message| message.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

fn candidates_of(prompt: &Prompt) -> Vec<Value> {
    let messages = prompt.messages();
    let data: Value = messages
        .last()
        .and_then(|message| serde_json::from_str(&message.content).ok())
        .unwrap_or_default();
    data["candidates"].as_array().cloned().unwrap_or_default()
}

#[test]
fn a_prompt_the_data_security_builder_made_its_instructions_the_points_and_their_files_diff() {
    let text = text_of_prompt(&prompt_of(&[
        email_point(json!({})),
        bucket_point(json!({})),
    ]));
    assert!(text.contains(&PULL_REQUEST_LEAK_REVIEW_INSTRUCTIONS[..80]));
    assert!(text.contains("Export cards for finance"));
    assert!(text.contains("logger.info"));
    assert!(text.contains("public-read"));
    // A file no point is in is not sent.
    assert!(!text.contains("Unrelated words"));
}

#[test]
fn never_what_production_knows_where_telemetry_held_it_the_scrub_rule_the_store_and_what_it_holds()
{
    let text = text_of_prompt(&prompt_of(&[
        email_point(json!({})),
        bucket_point(json!({})),
    ]));
    for known in PRODUCTION_ONLY {
        assert!(!text.contains(known), "{known} is sent");
    }
}

#[test]
fn never_what_data_security_knows_of_a_migrations_table() {
    let column = email_point(json!({
        "key": "column-key",
        "kind": "Migration",
        "checkId": "new-personal-data-column",
        "sink": null,
        "path": "db/migrations/20261124_add_billing_email.sql",
        "line": 1,
        "subject": "billing_email",
        "where": "orders",
        "text": "Adds the column `billing_email` to `orders`, whose name says it holds an email address.",
        "fix": "Store it only if you must.",
        "production": {
            "store": {
                "dataStoreId": "store-2",
                "name": "orders-db-prod-eu",
                "sensitivity": "Restricted",
                "dataTypeNames": ["Card number"],
                "exposure": "Public",
                "isNotEncryptedAtRest": true,
            },
            "table": {
                "name": "billing.orders",
                "dataTypeNames": ["Phone number"],
                "sameData": [{
                    "location": "billing.orders.contact_mail",
                    "dataTypeName": "Email address",
                    "lastSeenAt": "2026-11-20T10:00:00.000Z",
                }],
                "otherStoreCount": 2,
            },
        },
    }));
    let text = text_of_prompt(&build_prompt(
        "Bill to an address of its own",
        &[column],
        &[LeakFile {
            path: "db/migrations/20261124_add_billing_email.sql".to_string(),
            patch: Some(
                "@@ -0,0 +1,1 @@\n+ALTER TABLE orders ADD COLUMN billing_email TEXT;".to_string(),
            ),
        }],
        true,
    ));
    // The column the diff adds, as the diff says it.
    assert!(text.contains("billing_email"));
    for known in [
        "orders-db-prod-eu",
        "billing.orders",
        "contact_mail",
        "Phone number",
        "Card number",
        "Restricted",
        "Public",
        "store-2",
    ] {
        assert!(!text.contains(known), "{known} is sent");
    }
}

#[test]
fn each_point_by_its_id_as_the_diff_shows_it_and_whether_it_may_be_left_out() {
    let candidates = candidates_of(&prompt_of(&[
        email_point(json!({})),
        bucket_point(json!({})),
    ]));
    assert_eq!(
        candidates
            .iter()
            .map(|candidate| json!({
                "id": candidate["id"],
                "subject": candidate["name"],
                "sensitivity": candidate["sensitivity"],
                "mayDrop": candidate["mayDrop"],
            }))
            .collect::<Vec<_>>(),
        vec![
            json!({"id": "L1", "subject": "email", "sensitivity": "Confidential", "mayDrop": true}),
            json!({"id": "L2", "subject": "acl", "sensitivity": "Confidential", "mayDrop": false}),
        ]
    );
    // Its line as the change writes it, with the lines just around it.
    assert_eq!(
        candidates[0]["lines"],
        json!([
            "export async function signup(customer: Customer): Promise<void> {",
            "  logger.info(\"signup\", { email: customer.email });",
            "  await customers.create(customer);",
        ]
        .join("\n"))
    );
}

#[test]
fn a_public_bucket_a_known_store_keeps_from_failing_is_told_as_the_diff_says_it() {
    // The store holds nothing sensitive, so the check does not fail on it...
    let quiet = bucket_point(json!({"isBlocking": false, "failsCheck": false}));
    // ...which OneUptime AI is never told: it reads the diff's view.
    assert_eq!(
        candidates_of(&prompt_of(std::slice::from_ref(&quiet)))[0]["mayDrop"],
        json!(false)
    );
    assert!(fails_check_by_the_diff(&quiet, true));
    assert!(!fails_check_by_the_diff(&quiet, false));
    assert!(fails_check_by_the_diff(
        &email_point(json!({"failsCheck": true})),
        true
    ));
}

#[test]
fn at_most_a_dozen_points_are_read() {
    let points: Vec<ProductionReviewLeakJson> = (0..20)
        .map(|index| email_point(json!({ "key": format!("k{index}") })))
        .collect();
    assert_eq!(read_points(&section(points, 0)).len(), 12);
}

fn answer(candidates: Value) -> String {
    json!({ "candidates": candidates }).to_string()
}

fn two_points() -> Vec<ProductionReviewLeakJson> {
    vec![email_point(json!({})), bucket_point(json!({}))]
}

#[test]
fn an_answer_is_read_by_each_points_id_and_one_it_was_not_given_or_twice_is_dropped() {
    let readings = read_answer(
        &answer(json!([
            {"id": "L2", "keep": true, "text": "The bucket is public to the internet.", "fix": "Make it private again."},
            {"id": "L9", "keep": true, "text": "A leak it made up.", "fix": "Nothing."},
            {"id": "L2", "keep": false},
            {"id": "X1", "keep": true},
            {"id": "l1", "keep": false},
        ])),
        &two_points(),
    );
    assert_eq!(
        readings,
        Some(vec![
            PullRequestLeakReading {
                key: "bucket-key".to_string(),
                keep: true,
                text: Some("The bucket is public to the internet.".to_string()),
                fix: Some("Make it private again.".to_string()),
                replacement: None,
            },
            PullRequestLeakReading {
                key: "email-key".to_string(),
                keep: false,
                text: None,
                fix: None,
                replacement: None,
            },
        ])
    );
}

#[test]
fn a_point_the_check_fails_on_is_kept_whatever_the_answer_says() {
    let readings = read_answer(&answer(json!([{"id": "L2", "keep": false}])), &two_points());
    assert_eq!(readings.map(|readings| readings[0].keep), Some(true));
}

#[test]
fn a_suggested_line_that_could_close_a_fence_or_break_the_line_is_not_taken() {
    let readings = read_answer(
        &answer(json!([
            {"id": "L1", "keep": true, "replacement": ["```", "x"]},
            {"id": "L2", "keep": true, "replacement": ["  acl    = \"private\""]},
        ])),
        &two_points(),
    )
    .unwrap_or_default();
    assert_eq!(readings.len(), 2);
    assert_eq!(readings[0].replacement, None);
    assert_eq!(
        readings[1].replacement,
        Some(vec!["  acl    = \"private\"".to_string()])
    );
}

#[test]
fn an_answer_that_is_not_the_json_asked_for_is_none() {
    assert_eq!(read_answer("Sure! Here is", &two_points()), None);
    assert_eq!(read_answer("", &two_points()), None);
}

#[test]
fn the_section_as_oneuptime_ai_read_it() {
    let telemetry = email_point(json!({}));
    let other = email_point(json!({"key": "other-key", "line": 12, "subject": "phone"}));
    let unread = email_point(json!({"key": "unread-key", "subject": "name"}));
    let read = apply(
        &section(
            vec![telemetry.clone(), bucket_point(json!({})), other, unread],
            1,
        ),
        &[
            PullRequestLeakReading {
                key: "other-key".to_string(),
                keep: false,
                text: None,
                fix: None,
                replacement: None,
            },
            PullRequestLeakReading {
                key: "email-key".to_string(),
                keep: true,
                text: Some("Logs each customer's email on signup.".to_string()),
                fix: Some("Log the customer's id instead.".to_string()),
                replacement: Some(vec![
                    "  logger.info(\"signup\", { customerId: customer.id });".to_string(),
                ]),
            },
            PullRequestLeakReading {
                key: "bucket-key".to_string(),
                keep: true,
                text: None,
                fix: None,
                replacement: None,
            },
        ],
        &files(),
    );
    assert_eq!(
        read.points
            .iter()
            .map(|point| point.key.as_str())
            .collect::<Vec<_>>(),
        vec!["bucket-key", "email-key", "unread-key"]
    );
    assert_eq!(read.dropped_count, 2);
    assert!(read.is_ai_read);
    let worded = &read.points[1];
    assert_eq!(worded.text, "Logs each customer's email on signup.");
    assert_eq!(worded.fix, "Log the customer's id instead.");
    assert!(worded.is_ai_worded);
    assert_eq!(
        worded.suggestion,
        Some(ProductionReviewLeakSuggestionJson {
            start_line: 11,
            end_line: 11,
            original: vec!["  logger.info(\"signup\", { email: customer.email });".to_string()],
            replacement: vec!["  logger.info(\"signup\", { customerId: customer.id });".to_string()],
            is_by_ai: true,
        })
    );
    // What production knows stays with the point, for the comment and the page.
    assert_eq!(worded.production, telemetry.production);
    // One it did not word keeps the rules' words.
    assert!(!read.points[0].is_ai_worded);
}

/// A model of the test's own: answers what it is told to, and keeps what it was asked.
#[derive(Debug, Default)]
struct Scripted {
    answer: Option<String>,
    asked: Mutex<Vec<AiLogRequest>>,
}

#[async_trait::async_trait]
impl ProjectLlm for Scripted {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        self.asked.lock().push(request);
        match &self.answer {
            Some(content) => Ok(AiLogResponse {
                content: content.clone(),
                tool_calls: None,
                stop_reason: None,
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: log,
            }),
            None => Err(DbError::BadData("The provider is down".to_string())),
        }
    }
}

fn input<'a>(
    section: &'a ProductionReviewSensitiveDataJson,
    files: &'a [LeakFile],
    project_id: Uuid,
    ai_run_id: Uuid,
) -> LeakReviewInput<'a> {
    LeakReviewInput {
        project_id,
        ai_run_id,
        pull_request_title: "Export cards for finance",
        section,
        files,
        picked_llm_provider_id: None,
    }
}

#[tokio::test]
async fn one_read_asks_through_the_data_security_call_as_the_reviews_own_feature() {
    let model = Scripted {
        answer: Some(answer(
            json!([{"id": "L1", "keep": false}, {"id": "L2", "keep": true}]),
        )),
        ..Scripted::default()
    };
    let (project, run) = (Uuid::new_v4(), Uuid::new_v4());
    let original = section(two_points(), 0);
    let files = files();
    let result = read(&model, input(&original, &files, project, run)).await;
    let asked = model.asked.lock().clone();
    assert_eq!(asked.len(), 1);
    let request = &asked[0];
    assert_eq!(request.project_id, project);
    assert_eq!(request.ai_run_id, Some(run));
    assert_eq!(request.feature, "AI Data Security Pull Request Review");
    assert_eq!(request.temperature, Some(0.0));
    assert_eq!(request.request_retries, Some(0));
    // A slow model has the Response Timeout set on its provider.
    assert_eq!(request.seconds_on(None), 90);
    assert_eq!(request.seconds_on(Some(900)), 900);
    assert_eq!(request.max_tokens, Some(1500));
    assert!(request.protect_request_parameters);
    // Nothing of it kept in the AI Logs, nor on its span.
    assert!(!request.store_content_previews && !request.store_error_details);
    assert_eq!(request.record_content_in_telemetry, Some(false));
    assert_eq!(result.note, None);
    assert_eq!(
        result
            .section
            .points
            .iter()
            .map(|point| point.key.as_str())
            .collect::<Vec<_>>(),
        vec!["bucket-key"]
    );
    assert_eq!(result.section.dropped_count, 1);
}

#[tokio::test]
async fn an_answer_it_cannot_read_or_a_failed_call_leaves_the_rules_section_and_says_so() {
    let original = section(vec![email_point(json!({}))], 0);
    let files = files();
    for answer in [Some("not json".to_string()), None] {
        let model = Scripted {
            answer,
            ..Scripted::default()
        };
        let result = read(
            &model,
            input(&original, &files, Uuid::new_v4(), Uuid::new_v4()),
        )
        .await;
        assert_eq!(result.section, original);
        assert_eq!(result.note, Some(SensitiveDataAiNoteCode::Failed));
    }
}

#[tokio::test]
async fn no_points_nothing_is_asked() {
    let model = Scripted::default();
    let empty = section(Vec::new(), 0);
    let files = files();
    let result = read(
        &model,
        input(&empty, &files, Uuid::new_v4(), Uuid::new_v4()),
    )
    .await;
    assert_eq!(result.section, empty);
    assert_eq!(result.note, None);
    assert!(model.asked.lock().is_empty());
}

#[test]
fn the_same_points_and_diff_the_same_hash_whatever_production_knows_of_them() {
    let files = files();
    let title = "Export cards for finance";
    assert_eq!(
        input_hash(title, &[email_point(json!({}))], &files),
        input_hash(title, &[email_point(json!({"production": null}))], &files)
    );
}

#[test]
fn another_point_another_diff_or_another_title_another_hash() {
    let files = files();
    let title = "Export cards for finance";
    let hash = input_hash(title, &[email_point(json!({}))], &files);
    assert_ne!(
        input_hash(
            title,
            &[email_point(json!({})), bucket_point(json!({}))],
            &files
        ),
        hash
    );
    assert_ne!(
        input_hash(
            title,
            &[email_point(json!({}))],
            &[LeakFile {
                path: files[0].path.clone(),
                patch: Some(format!("{SIGNUP_PATCH}\n+// more")),
            }],
        ),
        hash
    );
    assert_ne!(
        input_hash("Another title", &[email_point(json!({}))], &files),
        hash
    );
    // Node's digest of the same input: the title, each point's key, line and failing, then each
    // file's path and patch, a line each.
    assert_eq!(
        input_hash("t", &[email_point(json!({}))], &[]),
        hex::encode(Sha256::digest(b"t\nemail-key|11|false\n"))
    );
}
