//! `UserOnCallCalendarFeedService`: a person's on-call calendar feed is created by OneUptime
//! alone, with one consistent token set, and never covers more days than a feed may.
//! `OnCallDutyPolicyScheduleCalendarFeedService` and `ProjectOnCallCalendarFeedService`: the feed
//! a schedule or a project shares is its one feed, of a schedule in its project, with a token
//! minted for it, and its settings in bounds.

use crate::common::{member, member_with, row, service, TestResult, PROJECT, USER_A, USER_B};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, PermissionScope, UserPermission};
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

/// The project's schedules.
const SCHEDULE: &str = "66666666-6666-4666-8666-666666666666";
const SECOND_SCHEDULE: &str = "66666666-6666-4666-8666-666666666667";
/// A schedule nobody made.
const NO_SCHEDULE: &str = "66666666-6666-4666-8666-666666666669";
/// Another project, and its schedule.
const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const OTHER_SCHEDULE: &str = "77777777-7777-4777-8777-777777777777";

const SCHEDULE_FEEDS: &str = "OnCallDutyPolicyScheduleCalendarFeed";
const PROJECT_FEEDS: &str = "ProjectOnCallCalendarFeed";

/// What a create whose gap is out of bounds is told.
const GAP_REFUSAL: &str = "Minimum gap must be a whole number of minutes between 1 and 10080.";

/// The project's two schedules, and another project with one of its own.
async fn schedules(pool: &sqlx::PgPool) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{OTHER_PROJECT}', 1, 'Globex', 'globex')"#
    )))
    .execute(pool)
    .await?;
    for (id, project, name) in [
        (SCHEDULE, PROJECT, "primary"),
        (SECOND_SCHEDULE, PROJECT, "secondary"),
        (OTHER_SCHEDULE, OTHER_PROJECT, "theirs"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{id}', '{project}', '{name}', '{name}', 'UTC', 1, 'User', now(), now())"#
        )))
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// What a shared feed holds of its project, its token and its settings.
#[derive(Debug, PartialEq)]
struct SharedFeed {
    project_id: String,
    token_hash: Option<String>,
    token_hint: Option<String>,
    rotated_at: Option<DateTime<Utc>>,
    past_days: i32,
    future_days: i32,
    minimum_gap_minutes: i32,
}

/// A shared feed's row, as read.
type SharedFeedRow = (
    Uuid,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
    i32,
    i32,
    i32,
);

/// The feed `id` of the shared feeds' `table`, as stored.
async fn stored_shared(
    pool: &sqlx::PgPool,
    table: &str,
    id: Uuid,
) -> Result<SharedFeed, Box<dyn std::error::Error>> {
    let (
        project_id,
        token_hash,
        token_hint,
        rotated_at,
        past_days,
        future_days,
        minimum_gap_minutes,
    ): SharedFeedRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "projectId", "tokenHash", "tokenHint", "rotatedAt", "pastDays", "futureDays",
                  "minimumGapMinutes"
             FROM "{table}" WHERE "_id" = $1"#
    )))
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(SharedFeed {
        project_id: project_id.to_string(),
        token_hash,
        token_hint,
        rotated_at,
        past_days,
        future_days,
        minimum_gap_minutes,
    })
}

/// How many feeds `table` holds.
async fn feeds_in(pool: &sqlx::PgPool, table: &str) -> Result<i64, sqlx::Error> {
    let (count,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT count(*) FROM "{table}""#
    )))
    .fetch_one(pool)
    .await?;
    Ok(count)
}

/// A master admin, in the project: past every permission, but not OneUptime.
fn master_admin() -> InteractionProps {
    let mut props = member(USER_A);
    props.is_master_admin = true;
    props
}

/// The shared feeds' `table`.
fn shared(table: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, &'static str> {
    find_table(table).ok_or("no table")
}

#[tokio::test]
async fn a_schedules_feed_is_its_one_feed_with_a_token_minted_for_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    schedules(&pool).await?;
    let service = service(&pool)?;
    let feeds = shared(SCHEDULE_FEEDS)?;
    let before = Utc::now() - Duration::seconds(5);

    // A member publishes the schedule's feed: a token minted for it, rotated now, in the
    // request's project; the days asked for clamped, the gap read from text (Node's values).
    let data = json!({
        "onCallDutyPolicyScheduleId": SCHEDULE,
        "pastDays": 400,
        "futureDays": 2,
        "minimumGapMinutes": "30",
    });
    let created = service
        .create(feeds, row(data), &member(USER_A), vec![])
        .await?;
    let (id, token) = id_and_token(&created.record)?;
    assert_eq!(token.len(), 43);
    let feed = stored_shared(&pool, SCHEDULE_FEEDS, id).await?;
    let rotated_at = feed.rotated_at.ok_or("not rotated")?;
    assert!(rotated_at >= before && rotated_at <= Utc::now());
    assert_eq!(
        feed,
        SharedFeed {
            project_id: PROJECT.to_string(),
            token_hash: Some(sha256(&token)),
            token_hint: Some(token[39..].to_string()),
            rotated_at: Some(rotated_at),
            past_days: 60,
            future_days: 7,
            minimum_gap_minutes: 30,
        }
    );

    // The schedule has its feed: a second is refused, in Node's words.
    let again = service
        .create(
            feeds,
            row(json!({"onCallDutyPolicyScheduleId": SCHEDULE})),
            &member(USER_A),
            vec![],
        )
        .await;
    assert_eq!(
        again.err(),
        Some(DbError::BadData(
            "This schedule already has a shared calendar feed. Regenerate or edit the existing one instead."
                .to_string()
        ))
    );

    // Another schedule, named by the relation a form posts: its own feed, with the days and
    // the gap a feed has when nothing says.
    let data = json!({"onCallDutyPolicySchedule": {"_id": SECOND_SCHEDULE}});
    let created = service
        .create(feeds, row(data), &member(USER_A), vec![])
        .await?;
    let (id, _) = id_and_token(&created.record)?;
    let (schedule,): (Uuid,) = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyScheduleId" FROM "OnCallDutyPolicyScheduleCalendarFeed" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(schedule.to_string(), SECOND_SCHEDULE);
    let feed = stored_shared(&pool, SCHEDULE_FEEDS, id).await?;
    assert_eq!(
        (feed.past_days, feed.future_days, feed.minimum_gap_minutes),
        (2, 90, 60)
    );
    assert_eq!(feeds_in(&pool, SCHEDULE_FEEDS).await?, 2);
    Ok(())
}

#[tokio::test]
async fn a_schedules_feed_names_a_schedule_of_its_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    schedules(&pool).await?;
    let service = service(&pool)?;
    let feeds = shared(SCHEDULE_FEEDS)?;
    let create = |data: Value, props: InteractionProps| {
        let service = &service;
        async move { service.create(feeds, row(data), &props, vec![]).await.err() }
    };
    let refusal = |message: &str| Some(DbError::BadData(message.to_string()));

    assert_eq!(
        create(json!({}), member(USER_A)).await,
        refusal("onCallDutyPolicyScheduleId is required")
    );
    // A schedule nobody made and another project's schedule are refused the same way by
    // ProjectReferencesService.onBeforeCreate before this hook runs, so a foreign id is
    // indistinguishable from one that matches nothing.
    for (schedule_id, label) in [(NO_SCHEDULE, "missing"), (OTHER_SCHEDULE, "other project")] {
        let refused = create(
            json!({"onCallDutyPolicyScheduleId": schedule_id}),
            member(USER_A),
        )
        .await;
        let message = match &refused {
            Some(DbError::BadData(message)) => message.as_str(),
            _ => "",
        };
        assert!(
            message.contains("references records that are not in this project"),
            "{label}: {refused:?}"
        );
    }
    // Two names for the schedule that disagree.
    let both = json!({
        "onCallDutyPolicyScheduleId": SCHEDULE,
        "onCallDutyPolicySchedule": {"_id": SECOND_SCHEDULE},
    });
    let conflicting = create(both, member(USER_A)).await;
    assert!(
        matches!(&conflicting, Some(DbError::BadData(_))),
        "{conflicting:?}"
    );
    // OneUptime's own create names a project, or is made in one.
    assert_eq!(
        create(
            json!({"onCallDutyPolicyScheduleId": SCHEDULE}),
            InteractionProps::root()
        )
        .await,
        refusal("projectId is required")
    );
    // A gap of no minutes (Node's value).
    assert_eq!(
        create(
            json!({"onCallDutyPolicyScheduleId": SCHEDULE, "minimumGapMinutes": 0}),
            member(USER_A)
        )
        .await,
        refusal(GAP_REFUSAL)
    );
    assert_eq!(feeds_in(&pool, SCHEDULE_FEEDS).await?, 0);
    Ok(())
}

#[tokio::test]
async fn a_token_oneuptime_minted_is_kept_and_one_anybody_else_chose_replaced() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    schedules(&pool).await?;
    let service = service(&pool)?;

    // The calendar API mints the token first, to answer with the link: OneUptime's is kept.
    let minted = format!("{}-_", "Ab3".repeat(13) + "xy");
    let data =
        json!({"projectId": PROJECT, "onCallDutyPolicyScheduleId": SCHEDULE, "token": minted});
    let created = service
        .create(
            shared(SCHEDULE_FEEDS)?,
            row(data),
            &InteractionProps::root(),
            vec![],
        )
        .await?;
    let (id, token) = id_and_token(&created.record)?;
    assert_eq!(token, minted);
    let feed = stored_shared(&pool, SCHEDULE_FEEDS, id).await?;
    assert_eq!(
        (feed.token_hash, feed.token_hint.as_deref()),
        (Some(sha256(&minted)), Some("xy-_"))
    );

    // A master admin passes every permission, but is not OneUptime: the token they chose is
    // replaced. A member's is refused.
    let data = json!({"onCallDutyPolicyScheduleId": SECOND_SCHEDULE, "token": minted});
    let created = service
        .create(shared(SCHEDULE_FEEDS)?, row(data), &master_admin(), vec![])
        .await?;
    let (id, token) = id_and_token(&created.record)?;
    assert_ne!(token, minted);
    assert_eq!(token.len(), 43);
    assert_eq!(
        stored_shared(&pool, SCHEDULE_FEEDS, id).await?.token_hash,
        Some(sha256(&token))
    );
    let by_member = service
        .create(
            shared(PROJECT_FEEDS)?,
            row(json!({ "token": minted })),
            &member(USER_A),
            vec![],
        )
        .await;
    assert_eq!(
        by_member.err(),
        Some(DbError::BadData(
            "User is not allowed to create on token column of Project On-Call Calendar Feed. \
             No permission allows it: the column is set by the server, not by a request."
                .to_string()
        ))
    );
    assert_eq!(feeds_in(&pool, PROJECT_FEEDS).await?, 0);
    Ok(())
}

#[tokio::test]
async fn a_projects_feed_is_its_one_feed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    schedules(&pool).await?;
    let service = service(&pool)?;
    let feeds = shared(PROJECT_FEEDS)?;

    // A gap below a minute is refused (Node's value), and nothing is written.
    let refused = service
        .create(
            feeds,
            row(json!({"minimumGapMinutes": -1})),
            &member(USER_A),
            vec![],
        )
        .await;
    assert_eq!(
        refused.err(),
        Some(DbError::BadData(GAP_REFUSAL.to_string()))
    );

    // A member publishes it, in the request's project; the days asked for clamped (Node's
    // values).
    let data = json!({"pastDays": 61, "futureDays": 181, "minimumGapMinutes": 120});
    let created = service
        .create(feeds, row(data), &member(USER_A), vec![])
        .await?;
    let (id, token) = id_and_token(&created.record)?;
    let feed = stored_shared(&pool, PROJECT_FEEDS, id).await?;
    assert_eq!(
        (
            feed.project_id.as_str(),
            feed.token_hash,
            feed.past_days,
            feed.future_days,
            feed.minimum_gap_minutes
        ),
        (PROJECT, Some(sha256(&token)), 60, 180, 120)
    );

    // The project has its feed: a second is refused, in Node's words.
    let again = service
        .create(feeds, row(json!({})), &member(USER_A), vec![])
        .await;
    assert_eq!(
        again.err(),
        Some(DbError::BadData(
            "This project already has a shared calendar feed. Regenerate or edit the existing one instead."
                .to_string()
        ))
    );

    // OneUptime's own create names its project, or is made in one.
    let root = InteractionProps::root();
    let nowhere = service.create(feeds, row(json!({})), &root, vec![]).await;
    assert_eq!(
        nowhere.err(),
        Some(DbError::BadData("projectId is required".to_string()))
    );
    let created = service
        .create(
            feeds,
            row(json!({"projectId": OTHER_PROJECT})),
            &root,
            vec![],
        )
        .await?;
    let (id, _) = id_and_token(&created.record)?;
    let feed = stored_shared(&pool, PROJECT_FEEDS, id).await?;
    assert_eq!(
        (feed.project_id.as_str(), feed.past_days, feed.future_days),
        (OTHER_PROJECT, 2, 90)
    );
    assert_eq!(feeds_in(&pool, PROJECT_FEEDS).await?, 2);
    Ok(())
}

/// The project's feed shows every schedule, so whoever reads only some of them neither publishes
/// it nor switches it back on, as the calendar page's own Publish and Rotate refuse them, nor
/// stops it from getting a new link when somebody leaves the project; they still switch it off,
/// and change what else their role lets them.
#[tokio::test]
async fn a_projects_feed_is_switched_on_only_by_who_reads_every_schedule() -> TestResult {
    const LABEL: &str = "77777777-7777-4777-8777-777777777777";
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    schedules(&pool).await?;
    let service = service(&pool)?;
    let feeds = shared(PROJECT_FEEDS)?;
    let allow = UserPermission::allow;
    let whole = || member_with(USER_B, vec![allow("OnCallMember")]);
    let narrower = [
        vec![allow("OnCallMember").with_labels([LABEL])],
        // Some schedules are kept from them by a team's block.
        vec![
            allow("OnCallMember"),
            UserPermission::block("ReadProjectOnCallDutyPolicySchedule").with_labels([LABEL]),
        ],
    ];
    let reads_none = [vec![allow("CreateProjectOnCallDutyPolicySchedule")]];
    let refusal = DbError::NotAuthorized(
        "You can see only some of this project's on-call schedules, so its calendar link is not yours to publish or rotate."
            .to_string(),
    );
    let change = |feed: Uuid, data: Value, props: InteractionProps| {
        let service = &service;
        async move {
            service
                .update_one_by_id(feeds, feed, row(data), None, &props)
                .await
                .err()
        }
    };
    let is_enabled = || {
        sqlx::query_scalar::<_, bool>(r#"SELECT "isEnabled" FROM "ProjectOnCallCalendarFeed""#)
            .fetch_one(&pool)
    };
    let rotates = || {
        sqlx::query_scalar::<_, bool>(
            r#"SELECT "rotateWhenMemberLeaves" FROM "ProjectOnCallCalendarFeed""#,
        )
        .fetch_one(&pool)
    };

    for rows in narrower.iter().chain(&reads_none) {
        let props = member_with(USER_B, rows.clone());
        let created = service.create(feeds, row(json!({})), &props, vec![]).await;
        assert_eq!(created.err(), Some(refusal.clone()), "{rows:?}");
    }
    assert_eq!(feeds_in(&pool, PROJECT_FEEDS).await?, 0);
    let created = service
        .create(feeds, row(json!({})), &whole(), vec![])
        .await?;
    let (feed, _) = id_and_token(&created.record)?;
    assert!(is_enabled().await?);

    for rows in &narrower {
        let props = || member_with(USER_B, rows.clone());
        assert_eq!(
            change(feed, json!({ "isEnabled": false, "pastDays": 9 }), props()).await,
            None,
            "{rows:?}"
        );
        assert!(!is_enabled().await?);
        for on in [json!(true), json!("true")] {
            assert_eq!(
                change(feed, json!({ "isEnabled": on }), props()).await,
                Some(refusal.clone()),
                "{rows:?} {on}"
            );
        }
        assert!(!is_enabled().await?);
        assert_eq!(
            change(feed, json!({ "pastDays": 5 }), props()).await,
            None,
            "{rows:?}"
        );
        assert_eq!(
            stored_shared(&pool, PROJECT_FEEDS, feed).await?.past_days,
            5
        );

        // The form sends every setting of the link: what it leaves as it is is no change.
        let settings = |on: Value| json!({ "pastDays": 5, "rotateWhenMemberLeaves": on });
        for on in [false, true, true] {
            assert_eq!(
                change(feed, settings(json!(on)), props()).await,
                None,
                "{rows:?} {on}"
            );
        }
        for off in [json!(false), json!("false")] {
            assert_eq!(
                change(feed, settings(off.clone()), props()).await,
                Some(refusal.clone()),
                "{rows:?} {off}"
            );
        }
        assert!(rotates().await?);
        assert_eq!(change(feed, settings(json!(false)), whole()).await, None);
        assert!(!rotates().await?);

        assert_eq!(
            change(feed, json!({ "isEnabled": true }), whole()).await,
            None
        );
        assert!(is_enabled().await?);
    }

    // Whoever changes only the schedules they own reads them all. OneUptime itself and a server
    // admin are held to no read.
    let owned = vec![allow("OnCallMember").with_scope(PermissionScope::Owned)];
    for props in [
        member_with(USER_B, owned),
        InteractionProps::root(),
        master_admin(),
    ] {
        assert_eq!(
            change(feed, json!({ "isEnabled": true }), props).await,
            None
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_shared_feeds_settings_are_kept_in_bounds_on_every_update() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    schedules(&pool).await?;
    let service = service(&pool)?;
    let root = InteractionProps::root();
    let schedule_feeds = shared(SCHEDULE_FEEDS)?;
    let data = json!({"projectId": PROJECT, "onCallDutyPolicyScheduleId": SCHEDULE});
    let created = service
        .create(schedule_feeds, row(data), &root, vec![])
        .await?;
    let (schedule_feed, _) = id_and_token(&created.record)?;
    let project_feeds = shared(PROJECT_FEEDS)?;
    let created = service
        .create(
            project_feeds,
            row(json!({"projectId": PROJECT})),
            &root,
            vec![],
        )
        .await?;
    let (project_feed, _) = id_and_token(&created.record)?;
    let settings = |feed: SharedFeed| (feed.past_days, feed.future_days, feed.minimum_gap_minutes);

    // Node's values: the days clamped, the gap kept.
    let update = row(json!({"pastDays": -1, "futureDays": 1000, "minimumGapMinutes": 15}));
    service
        .update_one_by_id(schedule_feeds, schedule_feed, update, None, &member(USER_A))
        .await?;
    assert_eq!(
        settings(stored_shared(&pool, SCHEDULE_FEEDS, schedule_feed).await?),
        (0, 180, 15)
    );
    // An update that names none of them leaves them.
    let update = row(json!({"includeCoverageGaps": true}));
    service
        .update_one_by_id(schedule_feeds, schedule_feed, update, None, &member(USER_A))
        .await?;
    assert_eq!(
        settings(stored_shared(&pool, SCHEDULE_FEEDS, schedule_feed).await?),
        (0, 180, 15)
    );
    // A gap over a week, or of part of a minute, is refused.
    for gap in [json!(10_081), json!(2.5)] {
        let update = row(json!({"minimumGapMinutes": gap}));
        let refused = service
            .update_one_by_id(schedule_feeds, schedule_feed, update, None, &member(USER_A))
            .await;
        assert_eq!(
            refused.err(),
            Some(DbError::BadData(GAP_REFUSAL.to_string()))
        );
    }

    // The project's feed: the days clamped, the gap read from text, the rest as written.
    let update = row(json!({"futureDays": 5, "minimumGapMinutes": "45", "isEnabled": false}));
    service
        .update_one_by_id(project_feeds, project_feed, update, None, &member(USER_A))
        .await?;
    assert_eq!(
        settings(stored_shared(&pool, PROJECT_FEEDS, project_feed).await?),
        (2, 7, 45)
    );
    let (enabled,): (bool,) =
        sqlx::query_as(r#"SELECT "isEnabled" FROM "ProjectOnCallCalendarFeed" WHERE "_id" = $1"#)
            .bind(project_feed)
            .fetch_one(&pool)
            .await?;
    assert!(!enabled);
    let update = row(json!({"minimumGapMinutes": "x"}));
    let refused = service
        .update_one_by_id(project_feeds, project_feed, update, None, &member(USER_A))
        .await;
    assert_eq!(
        refused.err(),
        Some(DbError::BadData(GAP_REFUSAL.to_string()))
    );
    Ok(())
}
