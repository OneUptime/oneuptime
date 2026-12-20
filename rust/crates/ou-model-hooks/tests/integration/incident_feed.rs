//! The incident feed writer (`incident_feed`), over a real PostgreSQL holding the Node
//! release's schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`),
//! with what Node's `IncidentFeedService.createIncidentFeedItem` writes.

use chrono::{TimeZone, Utc};
use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::incident_feed::{
    create_incident_feed_item, post_incident_feed_item, FeedApiKeyActor, IncidentFeedEventType,
    IncidentFeedItem, INCIDENT_FEED, UNNAMED_API_KEY_NAME,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const USER: &str = "44444444-4444-4444-8444-444444444444";
const STATE: &str = "a1000000-0000-4000-8000-000000000001";
const SEVERITY: &str = "a2000000-0000-4000-8000-000000000001";
const INCIDENT: &str = "a3000000-0000-4000-8000-000000000001";
/// An incident nobody created.
const NO_INCIDENT: &str = "a3000000-0000-4000-8000-000000000009";
const KEY: &str = "a4000000-0000-4000-8000-000000000001";
const RUN: &str = "a5000000-0000-4000-8000-000000000001";

#[tokio::test]
async fn severity_history_migration_preserves_existing_incidents_and_is_repeatable() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_baseline_pool().await?);
    let service = seeded(&pool).await?;
    for _ in 0..2 {
        for statement in
            include_str!("../../ou-db-pg/migrations/1809354500301-AddIncidentSeverityHistory.sql")
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&pool)
                .await?;
        }
    }
    let title: String =
        sqlx::query_scalar(r#"SELECT "title" FROM "Incident" WHERE "_id" = $1::uuid"#)
            .bind(INCIDENT)
            .fetch_one(&pool)
            .await?;
    assert_eq!(title, "Checkout is down");
    let mut entry = IncidentFeedItem::new(
        INCIDENT,
        PROJECT,
        IncidentFeedEventType::INCIDENT_UPDATED,
        "Severity changed.",
    );
    entry.incident_severity_changed_from_name = Some("Minor".into());
    entry.incident_severity_changed_to_name = Some("Critical".into());
    create_incident_feed_item(&service, entry).await?;
    let names: (String, String) = sqlx::query_as(r#"SELECT "incidentSeverityChangedFromName", "incidentSeverityChangedToName" FROM "IncidentFeed" WHERE "incidentId" = $1::uuid"#)
        .bind(INCIDENT).fetch_one(&pool).await?;
    assert_eq!(names, ("Minor".into(), "Critical".into()));
    Ok(())
}

/// A database holding a project with one incident and one person, and a `PgService` over it.
async fn seeded(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    let statements = [
        format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{PROJECT}', 1, 'Acme', 'acme')"#
        ),
        format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ('{USER}', 1, 'ada@example.com', 'ada')"#
        ),
        format!(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState") VALUES ('{STATE}', 1, '{PROJECT}', 'Identified', 'identified', '#FF0000', 1, true)"#
        ),
        format!(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ('{SEVERITY}', 1, '{PROJECT}', 'Critical', 'critical', '#FF0000', 1)"#
        ),
        format!(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId") VALUES ('{INCIDENT}', 1, '{PROJECT}', 'Checkout is down', 'checkout-is-down', '{STATE}', '{SEVERITY}')"#
        ),
    ];
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

/// One entry as it is stored.
#[derive(Debug, PartialEq)]
struct Entry {
    id: String,
    event_type: String,
    markdown: String,
    more: Option<String>,
    color: String,
    user_id: Option<String>,
    api_key_id: Option<String>,
    api_key_name: Option<String>,
    ai_run_id: Option<String>,
    saved: Option<Value>,
    posted_at: String,
}

/// The columns of an entry, as read.
type Row = (
    String,
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Value>,
    String,
);

/// The feed entries written, in the order they were written.
async fn entries(pool: &PgPool) -> Result<Vec<Entry>, sqlx::Error> {
    let rows: Vec<Row> = sqlx::query_as(
        r#"SELECT "_id"::text, "incidentFeedEventType", "feedInfoInMarkdown",
            "moreInformationInMarkdown", "displayColor", "userId"::text,
            "apiKeyId"::text, "apiKeyName", "aiRunId"::text,
            "savedFromChatMessage"::jsonb,
            to_char("postedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
           FROM "IncidentFeed" ORDER BY "createdAt", "_id""#,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Entry {
            id: row.0,
            event_type: row.1,
            markdown: row.2,
            more: row.3,
            color: row.4,
            user_id: row.5,
            api_key_id: row.6,
            api_key_name: row.7,
            ai_run_id: row.8,
            saved: row.9,
            posted_at: row.10,
        })
        .collect())
}

/// What `createIncidentFeedItem` writes: Blue500 and now unless told otherwise; the person
/// the entry is by, else the project API key - "API key" when it has no name; the AI run and
/// the chat message it tells of.
#[tokio::test]
async fn an_entry_is_written_as_node_writes_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let before = Utc::now();

    let plain = IncidentFeedItem::new(
        INCIDENT,
        PROJECT,
        IncidentFeedEventType::ROOT_CAUSE,
        "**Root cause**: the cache filled up.",
    );
    create_incident_feed_item(&service, plain).await?;

    let at = Utc
        .with_ymd_and_hms(2026, 3, 1, 9, 30, 0)
        .single()
        .ok_or("no such moment")?;
    let saved = json!({"workspaceType": "Slack", "authorName": "Bo"});
    let full = IncidentFeedItem::new(
        INCIDENT,
        PROJECT,
        IncidentFeedEventType::PRIVATE_NOTE,
        "Ada posted a private note.",
    )
    .more_information("The note.")
    .display_color("#ef4444")
    .user(USER)
    .api_key(FeedApiKeyActor::new(KEY, Some("Jira")))
    .posted_at(at)
    .ai_run(RUN)
    .saved_from_chat_message(saved.clone());
    let posted = post_incident_feed_item(&service, full).await;

    let unnamed_key = IncidentFeedItem::new(
        INCIDENT,
        PROJECT,
        IncidentFeedEventType::INCIDENT_UPDATED,
        "Updated.",
    )
    .api_key(FeedApiKeyActor::new(KEY, None));
    create_incident_feed_item(&service, unnamed_key).await?;
    let named_key = IncidentFeedItem::new(
        INCIDENT,
        PROJECT,
        IncidentFeedEventType::INCIDENT_UPDATED,
        "Updated again.",
    )
    .api_key(FeedApiKeyActor::new(KEY, Some("Jira")))
    .user("");
    create_incident_feed_item(&service, named_key).await?;
    // A key with no id names nobody.
    let no_key = IncidentFeedItem::new(
        INCIDENT,
        PROJECT,
        IncidentFeedEventType::INCIDENT_UPDATED,
        "And again.",
    )
    .api_key(FeedApiKeyActor::default());
    create_incident_feed_item(&service, no_key).await?;

    let written = entries(&pool).await?;
    let [plain, full, unnamed, named, keyless] = written.as_slice() else {
        return Err(format!("{written:?}").into());
    };
    assert_eq!(
        (
            plain.event_type.as_str(),
            plain.color.as_str(),
            &plain.user_id,
            &plain.api_key_id
        ),
        ("RootCause", "#3b82f6", &None, &None)
    );
    let posted_at = chrono::DateTime::parse_from_rfc3339(&plain.posted_at)?;
    assert!(
        posted_at >= before - chrono::Duration::seconds(1),
        "{posted_at}"
    );

    assert_eq!(posted.map(|posted| posted.feed_id), Some(full.id.clone()));
    assert_eq!(
        (
            full.event_type.as_str(),
            full.markdown.as_str(),
            full.more.as_deref(),
            full.color.as_str(),
            full.user_id.as_deref(),
            full.api_key_id.as_deref(),
            full.ai_run_id.as_deref(),
            &full.saved,
            full.posted_at.as_str(),
        ),
        (
            "PrivateNote",
            "Ada posted a private note.",
            Some("The note."),
            "#ef4444",
            Some(USER),
            None,
            Some(RUN),
            &Some(saved),
            "2026-03-01T09:30:00.000Z",
        )
    );
    assert_eq!(
        (
            unnamed.api_key_id.as_deref(),
            unnamed.api_key_name.as_deref()
        ),
        (Some(KEY), Some(UNNAMED_API_KEY_NAME))
    );
    assert_eq!(
        (
            named.api_key_id.as_deref(),
            named.api_key_name.as_deref(),
            named.user_id.as_deref()
        ),
        (Some(KEY), Some("Jira"), None)
    );
    assert_eq!((&keyless.api_key_id, &keyless.api_key_name), (&None, &None));
    Ok(())
}

/// An entry that can't be written is logged and fails nothing - unless its writer asks to
/// hear of it, in Node's words.
#[tokio::test]
async fn an_entry_that_cannot_be_written_fails_its_writer_only_when_asked() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let entry = |incident: &str, project: &str, markdown: &str| {
        IncidentFeedItem::new(
            incident,
            project,
            IncidentFeedEventType::INCIDENT_CREATED,
            markdown,
        )
    };
    let refusals = [
        (entry("", PROJECT, "Created."), "Incident ID is required"),
        (entry(INCIDENT, PROJECT, ""), "Log in markdown is required"),
        (entry(INCIDENT, "", "Created."), "Project ID is required"),
    ];
    for (item, refusal) in refusals {
        create_incident_feed_item(&service, item.clone()).await?;
        assert_eq!(
            post_incident_feed_item(&service, item.clone().throw_if_not_written()).await,
            None
        );
        assert_eq!(
            create_incident_feed_item(&service, item.throw_if_not_written()).await,
            Err(DbError::BadData(refusal.to_string()))
        );
    }

    // An incident that isn't there: the database refuses the entry.
    let missing = entry(NO_INCIDENT, PROJECT, "Created.");
    create_incident_feed_item(&service, missing.clone()).await?;
    assert!(
        create_incident_feed_item(&service, missing.throw_if_not_written())
            .await
            .is_err()
    );
    assert_eq!(entries(&pool).await?, Vec::new());
    Ok(())
}

/// `FeedApiKeyActorUtil.fromProps`: the key a write was made with by no person, named as it
/// was then - "API key" for one with no name - kept to 100 characters.
#[test]
fn the_key_a_write_names_is_the_one_no_person_made_it_with() {
    let jira = InteractionProps::for_api_key(PROJECT, KEY, Some("  Jira  "));
    assert_eq!(
        FeedApiKeyActor::from_props(&jira),
        FeedApiKeyActor::new(KEY, Some("Jira"))
    );
    let blank = InteractionProps::for_api_key(PROJECT, KEY, Some(" "));
    assert_eq!(
        FeedApiKeyActor::from_props(&blank),
        FeedApiKeyActor::new(KEY, Some(UNNAMED_API_KEY_NAME))
    );
    let long = InteractionProps::for_api_key(PROJECT, KEY, Some("k".repeat(120)));
    assert_eq!(
        FeedApiKeyActor::from_props(&long),
        FeedApiKeyActor::new(KEY, Some(&"k".repeat(100)))
    );
    let mut person = jira.clone();
    person.user_id = Some(USER.to_string());
    assert_eq!(
        FeedApiKeyActor::from_props(&person),
        FeedApiKeyActor::default()
    );
    assert_eq!(
        FeedApiKeyActor::from_props(&InteractionProps::root()),
        FeedApiKeyActor::default()
    );
    assert_eq!(INCIDENT_FEED.table, "IncidentFeed");
    assert_eq!(
        IncidentFeedEventType::VIDEO_CALL_SUMMARY.as_str(),
        "VideoCallSummary"
    );
}
