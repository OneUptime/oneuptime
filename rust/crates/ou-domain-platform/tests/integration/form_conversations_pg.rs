//! What several people do to the conversation of a request at the same moment (#17449), on
//! PostgreSQL: each of them changes the row of what they did, and nothing of what others did.

use crate::common::{send, send_json, user_headers, HttpResponse, TestResult};
use crate::public_form_files_pg::{no_scanner, start_form, text_file, TestForm};
use axum::http::{Method, StatusCode};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{PlatformConfig, PlatformStore};
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::BTreeMap;
use std::time::Duration;
use uuid::Uuid;

const ANN: &str = "ann@acme.test";
const BOB: &str = "bob@acme.test";
const CAROL: &str = "carol@acme.test";

/// A request Ann sent through a form, which opened an incident.
struct Request {
    form: TestForm,
    project: String,
    /// Somebody of the team, who may edit the incident.
    user: String,
    incident: Uuid,
    /// Ann's link.
    ann: String,
}

async fn start_request() -> TestResult<Option<Request>> {
    let Some(form) = start_form(no_scanner()).await? else {
        return Ok(None);
    };
    let ann = form.follow(json!([])).await?;
    let incident = sqlx::query_scalar(r#"SELECT "_id" FROM "Incident""#)
        .fetch_one(&form.pool)
        .await?;
    let user = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'dana@acme.test', 'Dana', 'dana', NOW(), NOW())"#,
    )
    .bind(user)
    .execute(&form.pool)
    .await?;
    Ok(Some(Request {
        project: form.project_id.to_string(),
        user: user.to_string(),
        incident,
        ann,
        form,
    }))
}

impl Request {
    fn page_of_team(&self) -> String {
        format!("/api/form-follow-up/Incident/{}", self.incident)
    }

    /// What the team does on the incident's page, and what the page shows after it.
    async fn team(&self, action: &str, body: Value) -> TestResult<Value> {
        let path = format!("{}/{action}", self.page_of_team());
        let headers = user_headers(&self.user, &self.project);
        let answer = send_json(&self.form.router, Method::POST, &path, &headers, &body).await?;
        assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.text()?);
        answer.json()
    }

    /// What the incident's page shows of the request now.
    async fn seen_by_team(&self) -> TestResult<Value> {
        let headers = user_headers(&self.user, &self.project);
        let path = self.page_of_team();
        let answer = send(&self.form.router, Method::GET, &path, &headers, None).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
        answer.json()
    }

    /// What somebody does on the form's page with the link they were emailed.
    async fn with_link(
        &self,
        link: &str,
        action: &str,
        mut body: Value,
    ) -> TestResult<HttpResponse> {
        body["access"] = json!({ "credential": link });
        self.form.post(action, &body).await
    }

    /// The same, for what has to go through.
    async fn follower(&self, link: &str, action: &str, body: Value) -> TestResult<Value> {
        let answer = self.with_link(link, action, body).await?;
        assert_eq!(
            answer.status,
            StatusCode::OK,
            "{action}: {}",
            answer.text()?
        );
        answer.json()
    }

    /// The link somebody who follows the request was emailed.
    async fn link_of(&self, email: &str) -> TestResult<String> {
        let (id, token): (Uuid, String) = sqlx::query_as(
            r#"SELECT "_id", "accessToken" FROM "FormSubmissionFollower"
               WHERE "email" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(email)
        .fetch_one(&self.form.pool)
        .await?;
        let secret = PlatformConfig::default().encryption_secret;
        Ok(format!(
            "{id}-{}",
            ou_crypto::decrypt_strict(&token, &secret).ok_or("not encrypted with this secret")?
        ))
    }

    /// Every row of the request, its followers and its messages, by id.
    async fn rows(&self) -> TestResult<BTreeMap<String, Value>> {
        let rows: Vec<Value> = sqlx::query_scalar(
            r#"SELECT to_jsonb(r) FROM "FormSubmission" r
               UNION ALL SELECT to_jsonb(r) FROM "FormSubmissionFollower" r
               UNION ALL SELECT to_jsonb(r) FROM "FormSubmissionMessage" r"#,
        )
        .fetch_all(&self.form.pool)
        .await?;
        rows.into_iter()
            .map(|row| Ok((row["_id"].as_str().ok_or("no id")?.to_string(), row)))
            .collect()
    }
}

/// What the messages say, or who the people are, that `view` shows.
fn shown(view: &Value, list: &str, field: &str) -> Vec<String> {
    view[list]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry[field].as_str().map(str::to_string))
        .collect()
}

/// Lets nobody write to `table` until it is given back: who has to stands between having read what
/// is there and writing to it.
pub(crate) async fn hold(pool: &PgPool, table: &str) -> TestResult<Transaction<'static, Postgres>> {
    let mut held = pool.begin().await?;
    let sql = format!(r#"LOCK TABLE "{table}" IN EXCLUSIVE MODE"#);
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .execute(&mut *held)
        .await?;
    Ok(held)
}

/// Waits until what `sql` asks is so.
pub(crate) async fn until(pool: &PgPool, sql: &'static str, about: &str) -> TestResult {
    for _ in 0..1500 {
        if sqlx::query_scalar(sql).bind(about).fetch_one(pool).await? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err(format!("waited for {about} in vain").into())
}

/// Whether somebody waits to write to a table.
pub(crate) const SOMEBODY_WAITS: &str = r#"SELECT EXISTS (
    SELECT 1 FROM pg_locks
    WHERE NOT granted AND "relation" = to_regclass($1)
      AND "database" = (SELECT oid FROM pg_database WHERE datname = current_database()))"#;

/// Whether a message is in the conversation.
const MESSAGE_IS_STORED: &str =
    r#"SELECT EXISTS (SELECT 1 FROM "FormSubmissionMessage" WHERE "message" LIKE $1)"#;

/// A reply is recorded as a person's when somebody of the team wrote it (#20511); Ann, who
/// replies with her link, has no account.
#[tokio::test]
async fn a_reply_of_the_team_is_recorded_as_written_by_a_person() -> TestResult {
    let request = ou_testkit::or_skip!(start_request().await?);
    let reply = json!({ "message": "We are on it" });
    request.team("reply", reply).await?;
    let answer = json!({ "answers": { "message": "Thank you" } });
    request
        .follower(&request.ann, "follow-up/reply", answer)
        .await?;
    let written: Vec<(String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "message", "createdByActorType", "createdByUserId"::text
           FROM "FormSubmissionMessage" ORDER BY "createdAt""#,
    )
    .fetch_all(&request.form.pool)
    .await?;
    let team = Some(request.user.clone());
    let expected = [
        ("We are on it", "User", team),
        ("Thank you", "System", None),
    ];
    let expected = expected.map(|(text, by, user)| (text.to_string(), by.to_string(), user));
    assert_eq!(written, expected);
    Ok(())
}

/// A reply of the team waits for its private note, which may have to reach a chat first.
/// Meanwhile Ann writes, Bob stops following and Carol is added: all of it stays.
#[tokio::test]
async fn a_reply_of_the_team_keeps_what_happens_while_it_is_saved() -> TestResult {
    let request = ou_testkit::or_skip!(start_request().await?);
    let pool = &request.form.pool;
    request.team("people", json!({ "email": BOB })).await?;
    let bob = request.link_of(BOB).await?;

    let held = hold(pool, "IncidentInternalNote").await?;
    let reply = request.team("reply", json!({ "message": "We are on it" }));
    let meanwhile = async {
        until(pool, SOMEBODY_WAITS, r#""IncidentInternalNote""#).await?;
        // Ann's message is stored before her own note, which has to wait as well.
        let message = request.follower(
            &request.ann,
            "follow-up/reply",
            json!({ "answers": { "message": "It gets worse" } }),
        );
        let others = async {
            until(pool, MESSAGE_IS_STORED, "It gets worse").await?;
            request.follower(&bob, "follow-up/stop", json!({})).await?;
            let add = json!({ "email": CAROL });
            request
                .follower(&request.ann, "follow-up/people", add)
                .await?;
            let carol = request.link_of(CAROL).await?;
            held.commit().await?;
            TestResult::Ok(carol)
        };
        let (message, carol) = tokio::join!(message, others);
        message?;
        carol
    };
    let (reply, carol) = tokio::join!(reply, meanwhile);
    let carol = carol?;

    let messages = ["It gets worse", "We are on it"];
    let people = [ANN, CAROL];
    for view in [reply?, request.seen_by_team().await?] {
        assert_eq!(shown(&view, "messages", "text"), messages);
        assert_eq!(shown(&view, "people", "email"), people);
    }
    let view = request
        .follower(&request.ann, "follow-up", json!({}))
        .await?;
    assert_eq!(shown(&view, "people", "email"), people);
    assert_eq!(view["messages"].as_array().map(Vec::len), Some(2));
    // Carol's link works, and Bob's no longer does.
    request.follower(&carol, "follow-up", json!({})).await?;
    let gone = request.with_link(&bob, "follow-up", json!({})).await?;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    Ok(())
}

/// A message of Ann's waits until its file is stored. Meanwhile the team replies, takes Bob off the
/// request and adds Carol: all of it stays.
#[tokio::test]
async fn a_message_of_the_requester_keeps_what_happens_while_it_is_saved() -> TestResult {
    let request = ou_testkit::or_skip!(start_request().await?);
    let pool = &request.form.pool;
    let view = request.team("people", json!({ "email": BOB })).await?;
    let bob = request.link_of(BOB).await?;
    let bobs_id = view["people"][1]["id"]
        .as_str()
        .ok_or("Bob does not follow")?;

    let held = hold(pool, "File").await?;
    let answers = json!({ "message": "See the log", "files": [text_file("error.log", "boom")] });
    let message = request.follower(
        &request.ann,
        "follow-up/reply",
        json!({ "answers": answers }),
    );
    let meanwhile = async {
        until(pool, SOMEBODY_WAITS, r#""File""#).await?;
        let reply = json!({ "message": "Send us the log" });
        request.team("reply", reply).await?;
        request
            .team(&format!("people/{bobs_id}/remove"), json!({}))
            .await?;
        request.team("people", json!({ "email": CAROL })).await?;
        let carol = request.link_of(CAROL).await?;
        held.commit().await?;
        TestResult::Ok(carol)
    };
    let (message, carol) = tokio::join!(message, meanwhile);
    let (carol, message) = (carol?, message?);

    let people = [ANN, CAROL];
    assert_eq!(shown(&message, "people", "email"), people);
    assert_eq!(message["messages"].as_array().map(Vec::len), Some(2));
    let view = request.seen_by_team().await?;
    assert_eq!(
        shown(&view, "messages", "text"),
        ["Send us the log", "See the log"]
    );
    assert_eq!(shown(&view, "people", "email"), people);
    request.follower(&carol, "follow-up", json!({})).await?;
    let gone = request.with_link(&bob, "follow-up", json!({})).await?;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    Ok(())
}

/// Which rows are new (`+`), written again (`~`) and gone (`-`), named by the address or the text
/// they hold.
fn difference(before: &BTreeMap<String, Value>, after: &BTreeMap<String, Value>) -> Vec<String> {
    let name = |row: &Value| {
        let known = ["email", "message", "submitterEmail"];
        let name = known.iter().find_map(|column| row[column].as_str());
        name.unwrap_or_default().to_string()
    };
    let mut lines = Vec::new();
    for (id, row) in after {
        match before.get(id) {
            None => lines.push(format!("+ {}", name(row))),
            Some(old) if old != row => lines.push(format!("~ {}", name(row))),
            Some(_) => {}
        }
    }
    let gone = before.iter().filter(|(id, _)| !after.contains_key(*id));
    lines.extend(gone.map(|(_, row)| format!("- {}", name(row))));
    lines.sort();
    lines
}

/// Whatever somebody does to a conversation writes the row of what they did, and no other: only a
/// submission writes a whole one.
#[tokio::test]
async fn each_change_of_a_conversation_writes_one_row() -> TestResult {
    let request = ou_testkit::or_skip!(start_request().await?);
    let mut rows = request.rows().await?;
    assert_eq!(rows.len(), 2, "the submission, and Ann who follows it");
    let mut written = async || -> TestResult<Vec<String>> {
        let now = request.rows().await?;
        let lines = difference(&rows, &now);
        rows = now;
        Ok(lines)
    };

    request
        .team("reply", json!({ "message": "We are on it" }))
        .await?;
    assert_eq!(written().await?, ["+ We are on it"]);
    let message = json!({ "answers": { "message": "Thank you" } });
    request
        .follower(&request.ann, "follow-up/reply", message)
        .await?;
    assert_eq!(written().await?, ["+ Thank you"]);

    let view = request
        .team("people", json!({ "email": BOB, "name": "Bob" }))
        .await?;
    assert_eq!(written().await?, [format!("+ {BOB}")]);
    assert_eq!(view["people"][1]["name"], "Bob");
    let bobs_id = view["people"][1]["id"].as_str().ok_or("no id")?;
    let bob = request.link_of(BOB).await?;
    request
        .follower(&bob, "follow-up/people", json!({ "email": CAROL }))
        .await?;
    assert_eq!(written().await?, [format!("+ {CAROL}")]);

    let carol = request.link_of(CAROL).await?;
    let message = json!({ "answers": { "message": "Same here" } });
    request.follower(&carol, "follow-up/reply", message).await?;
    assert_eq!(written().await?, ["+ Same here"]);
    // Whoever stops following is not kept, but for what they wrote.
    request
        .follower(&carol, "follow-up/stop", json!({}))
        .await?;
    assert_eq!(
        written().await?,
        [format!("- {CAROL}"), "~ Same here".to_string()]
    );
    let view = request
        .team(&format!("people/{bobs_id}/remove"), json!({}))
        .await?;
    assert_eq!(written().await?, [format!("- {BOB}")]);
    assert_eq!(shown(&view, "people", "email"), [ANN]);
    let messages = ["We are on it", "Thank you", "Same here"];
    assert_eq!(shown(&view, "messages", "text"), messages);

    // Whoever is added again gets a new row, with a new link.
    request.team("people", json!({ "email": BOB })).await?;
    assert_eq!(written().await?, [format!("+ {BOB}")]);
    let gone = request.with_link(&bob, "follow-up", json!({})).await?;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    let link = request.link_of(BOB).await?;
    request.follower(&link, "follow-up", json!({})).await?;
    Ok(())
}

/// The team reads what is wrong with a reply that cannot be sent, and nothing of it is stored.
#[tokio::test]
async fn a_reply_that_cannot_be_sent_says_why() -> TestResult {
    let request = ou_testkit::or_skip!(start_request().await?);
    let rows = request.rows().await?;
    let headers = user_headers(&request.user, &request.project);
    let incident = request.incident.to_string();
    // A page counts a letter outside the first 65,536 as two.
    let (long, wide) = ("m".repeat(10_001), "\u{1d542}".repeat(5_001));
    let (blank, too_long) = (
        "Write a reply before sending it.",
        "A message cannot be more than 10000 characters.",
    );
    let nobody =
        "This record was not created through a form, so there is nobody to follow up with.";
    for (kind, id, message, status, words) in [
        ("Incident", incident.as_str(), " \n", 400, blank),
        ("Incident", incident.as_str(), long.as_str(), 400, too_long),
        ("Incident", incident.as_str(), wide.as_str(), 400, too_long),
        (
            "Incident",
            "9b1c5f0e-6f0a-4a7e-9d65-0c6b1c1f2a3b",
            "Hello",
            404,
            nobody,
        ),
        (
            "Incident",
            "the-first",
            "Hello",
            400,
            "The record id is not a valid id.",
        ),
        (
            "Monitor",
            incident.as_str(),
            "Hello",
            400,
            "Unknown record type. Use one of: Incident, ScheduledMaintenance, Alert.",
        ),
    ] {
        let path = format!("/api/form-follow-up/{kind}/{id}/reply");
        let body = json!({ "message": message });
        let answer = send_json(&request.form.router, Method::POST, &path, &headers, &body).await?;
        assert_eq!(answer.status.as_u16(), status, "{path}: {}", answer.text()?);
        assert_eq!(answer.json()?["message"], words, "{path}");
    }
    assert_eq!(request.rows().await?, rows);
    Ok(())
}

/// The team's page of a request says which submission it is, when it came and who follows it,
/// however many came after it.
#[tokio::test]
async fn an_older_request_is_found_among_many_newer_ones() -> TestResult {
    let request = ou_testkit::or_skip!(start_request().await?);
    let submission: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "FormSubmission""#)
        .fetch_one(&request.form.pool)
        .await?;
    let before = request.seen_by_team().await?;
    assert_eq!(before["submissionId"], json!(submission));
    sqlx::query(
        r#"INSERT INTO "FormSubmission" ("_id", "version", "projectId", "formId", "answers",
               "targetType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, "projectId", "formId", '[]', "targetType",
                  NOW() + INTERVAL '1 minute', NOW()
           FROM "FormSubmission", generate_series(1, 201)"#,
    )
    .execute(&request.form.pool)
    .await?;
    assert_eq!(request.seen_by_team().await?, before);
    Ok(())
}

/// `pg_set_follow_up_follower_token` encrypts and persists the rotated follower access token,
/// and ignores a non-UUID follower ID cleanly without touching existing rows.
#[tokio::test]
async fn pg_set_follow_up_follower_token_updates_encrypted_token_and_ignores_invalid_id(
) -> TestResult {
    let request = ou_testkit::or_skip!(start_request().await?);
    let (follower_id, form_id): (Uuid, Uuid) = sqlx::query_as(
        r#"SELECT "_id", "formId" FROM "FormSubmissionFollower" WHERE "deletedAt" IS NULL LIMIT 1"#,
    )
    .fetch_one(&request.form.pool)
    .await?;

    let cfg = PlatformConfig {
        encryption_secret: "form-follow-up-token-test-secret-0123456789abcdef".to_string(),
        ..PlatformConfig::default()
    };
    let store = PgPlatformStore::new(request.form.pool.clone(), &cfg);

    // Non-UUID follower ID is a clean no-op.
    store
        .set_follow_up_follower_token("not-a-uuid", "ignored-token")
        .await?;

    // Valid follower ID writes an encrypted token that decrypts back through find_form_follow_up_by_follower.
    store
        .set_follow_up_follower_token(&follower_id.to_string(), "rotated-secret-token-42")
        .await?;
    let raw_stored: String = sqlx::query_scalar(
        r#"SELECT "accessToken" FROM "FormSubmissionFollower" WHERE "_id" = $1"#,
    )
    .bind(follower_id)
    .fetch_one(&request.form.pool)
    .await?;
    assert_ne!(
        raw_stored, "rotated-secret-token-42",
        "token must be stored encrypted"
    );
    let (_, follower) = store
        .find_form_follow_up_by_follower(&form_id.to_string(), &follower_id.to_string())
        .await?
        .ok_or("follower missing")?;
    assert_eq!(
        follower.access_token.as_deref(),
        Some("rotated-secret-token-42")
    );
    Ok(())
}
