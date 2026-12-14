//! `UserOnCallCalendarFeedService`: a person's on-call calendar feed is created by OneUptime
//! alone, with one consistent token set, and never covers more days than a feed may.

use crate::common::{member, row, service, TestResult, PROJECT, USER_A, USER_B};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps};
use ou_domain_incidents::hooks::CALENDAR_FEEDS_FROM_THE_API_MESSAGE;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// What a feed holds of its token and its days.
#[derive(Debug, PartialEq)]
struct Feed {
    token_hash: Option<String>,
    token_hint: Option<String>,
    previous_token_hash: Option<String>,
    previous_token_expires_at: Option<DateTime<Utc>>,
    rotated_at: Option<DateTime<Utc>>,
    past_days: i32,
    future_days: i32,
}

/// A feed's row, as read.
type FeedRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    i32,
    i32,
);

/// The feed `id` as stored.
async fn stored(pool: &sqlx::PgPool, id: Uuid) -> Result<Feed, Box<dyn std::error::Error>> {
    let (
        token_hash,
        token_hint,
        previous_token_hash,
        previous_token_expires_at,
        rotated_at,
        past_days,
        future_days,
    ): FeedRow = sqlx::query_as(
        r#"SELECT "tokenHash", "tokenHint", "previousTokenHash", "previousTokenExpiresAt",
                  "rotatedAt", "pastDays", "futureDays"
             FROM "UserOnCallCalendarFeed" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(Feed {
        token_hash,
        token_hint,
        previous_token_hash,
        previous_token_expires_at,
        rotated_at,
        past_days,
        future_days,
    })
}

/// A token's hash, as Node's `crypto.createHash("sha256")` writes it.
fn sha256(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// The id and the plaintext token of a created feed.
fn id_and_token(record: &ou_db_pg::PgRow) -> Result<(Uuid, String), Box<dyn std::error::Error>> {
    let id = Uuid::parse_str(record["_id"].as_str().ok_or("no _id")?)?;
    let token = record["token"].as_str().ok_or("no token")?.to_string();
    Ok((id, token))
}

#[tokio::test]
async fn oneuptime_creates_a_feed_with_one_token_set_and_the_days_a_feed_may_cover() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    let service = service(&pool)?;
    let feeds = find_table("UserOnCallCalendarFeed").ok_or("no table")?;
    let root = InteractionProps::root();
    let before = Utc::now() - Duration::seconds(5);

    // A new token, its hash and hint, rotated now; a previous token the create names dropped;
    // the days asked for clamped.
    let data = json!({
        "projectId": PROJECT,
        "userId": USER_A,
        "previousTokenHash": "f".repeat(64),
        "previousTokenExpiresAt": "2030-01-01T00:00:00.000Z",
        "pastDays": " 90 ",
        "futureDays": 3,
    });
    let created = service.create(feeds, row(data), &root, vec![]).await?;
    let (id, token) = id_and_token(&created.record)?;
    assert_eq!(token.len(), 43);
    assert!(token
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'));
    let feed = stored(&pool, id).await?;
    let rotated_at = feed.rotated_at.ok_or("not rotated")?;
    assert!(rotated_at >= before && rotated_at <= Utc::now());
    assert_eq!(
        feed,
        Feed {
            token_hash: Some(sha256(&token)),
            token_hint: Some(token[39..].to_string()),
            previous_token_hash: None,
            previous_token_expires_at: None,
            rotated_at: Some(rotated_at),
            past_days: 60,
            future_days: 7,
        }
    );

    // Days the create does not give are the defaults. Its project is the request's when it
    // names none.
    let mut in_project = InteractionProps::root();
    in_project.tenant_id = Some(PROJECT.to_string());
    let created = service
        .create(feeds, row(json!({"userId": USER_B})), &in_project, vec![])
        .await?;
    let (id, _) = id_and_token(&created.record)?;
    let feed = stored(&pool, id).await?;
    assert_eq!((feed.past_days, feed.future_days), (2, 90));
    let (project,): (Uuid,) =
        sqlx::query_as(r#"SELECT "projectId" FROM "UserOnCallCalendarFeed" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(project.to_string(), PROJECT);
    Ok(())
}

#[tokio::test]
async fn a_token_oneuptime_minted_first_is_kept_and_a_misshapen_one_replaced() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    let service = service(&pool)?;
    let feeds = find_table("UserOnCallCalendarFeed").ok_or("no table")?;
    let root = InteractionProps::root();

    // The calendar API mints the token first, to hand it back once: it is kept.
    let minted = format!("{}-_", "Ab3".repeat(13) + "xy");
    let data = json!({"projectId": PROJECT, "userId": USER_A, "token": minted});
    let created = service.create(feeds, row(data), &root, vec![]).await?;
    let (id, token) = id_and_token(&created.record)?;
    assert_eq!(token, minted);
    let feed = stored(&pool, id).await?;
    assert_eq!(feed.token_hash, Some(sha256(&minted)));
    assert_eq!(feed.token_hint.as_deref(), Some("xy-_"));

    // A token that is not shaped as one is replaced by a new one.
    let misshapen = "a".repeat(42);
    let data = json!({"projectId": PROJECT, "userId": USER_B, "token": misshapen});
    let created = service.create(feeds, row(data), &root, vec![]).await?;
    let (id, token) = id_and_token(&created.record)?;
    assert_ne!(token, misshapen);
    assert_eq!(token.len(), 43);
    assert_eq!(stored(&pool, id).await?.token_hash, Some(sha256(&token)));
    Ok(())
}

#[tokio::test]
async fn nobody_but_oneuptime_creates_a_feed_and_one_names_its_person() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    let service = service(&pool)?;
    let feeds = find_table("UserOnCallCalendarFeed").ok_or("no table")?;
    let data = || row(json!({"projectId": PROJECT, "userId": USER_A}));

    // A master admin passes the table's permissions, which let nobody create, and is refused
    // here; a member of the project is refused by them before.
    let mut master_admin = member(USER_A);
    master_admin.is_master_admin = true;
    assert_eq!(
        service
            .create(feeds, data(), &master_admin, vec![])
            .await
            .err(),
        Some(DbError::NotAuthorized(
            CALENDAR_FEEDS_FROM_THE_API_MESSAGE.to_string()
        ))
    );
    let by_member = service.create(feeds, data(), &member(USER_A), vec![]).await;
    assert!(matches!(by_member, Err(DbError::NotAuthorized(_))));

    let root = InteractionProps::root();
    assert_eq!(
        service
            .create(feeds, row(json!({"userId": USER_A})), &root, vec![])
            .await
            .err(),
        Some(DbError::BadData("projectId is required".to_string()))
    );
    assert_eq!(
        service
            .create(feeds, row(json!({"projectId": PROJECT})), &root, vec![])
            .await
            .err(),
        Some(DbError::BadData("userId is required".to_string()))
    );
    let (count,): (i64,) = sqlx::query_as(r#"SELECT count(*) FROM "UserOnCallCalendarFeed""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
async fn a_feeds_days_are_clamped_on_every_update() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    let service = service(&pool)?;
    let feeds = find_table("UserOnCallCalendarFeed").ok_or("no table")?;
    let root = InteractionProps::root();
    let data = json!({"projectId": PROJECT, "userId": USER_A, "pastDays": 5, "futureDays": 30});
    let created = service.create(feeds, row(data), &root, vec![]).await?;
    let (id, _) = id_and_token(&created.record)?;
    let days = |feed: Feed| (feed.past_days, feed.future_days);

    // Its person sets them: too far back, and nothing ahead, are clamped.
    let update = row(json!({"pastDays": 999, "futureDays": Value::Null}));
    service
        .update_one_by_id(feeds, id, update, None, &member(USER_A))
        .await?;
    assert_eq!(days(stored(&pool, id).await?), (60, 90));

    // An update that names neither leaves them as they are.
    let update = row(json!({"includeCoveringShifts": false}));
    service
        .update_one_by_id(feeds, id, update, None, &root)
        .await?;
    assert_eq!(days(stored(&pool, id).await?), (60, 90));

    // Read from text, rounded down, and kept to their bounds.
    let update = row(json!({"pastDays": "-3", "futureDays": "200.9"}));
    service
        .update_one_by_id(feeds, id, update, None, &root)
        .await?;
    assert_eq!(days(stored(&pool, id).await?), (0, 180));
    let update = row(json!({"futureDays": "12.7"}));
    service
        .update_one_by_id(feeds, id, update, None, &root)
        .await?;
    assert_eq!(days(stored(&pool, id).await?), (0, 12));
    Ok(())
}
