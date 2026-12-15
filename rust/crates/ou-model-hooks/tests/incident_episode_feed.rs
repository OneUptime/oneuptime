//! The incident episode feed writer (`incident_episode_feed`), over a real PostgreSQL holding the
//! Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`), with what Node's
//! `IncidentEpisodeFeedService.createIncidentEpisodeFeedItem` writes.

use chrono::{TimeZone, Utc};
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::incident_episode_feed::{
    create_incident_episode_feed_item, IncidentEpisodeFeedEventType, IncidentEpisodeFeedItem,
    INCIDENT_EPISODE_FEED,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const USER: &str = "44444444-4444-4444-8444-444444444444";
const STATE: &str = "b1000000-0000-4000-8000-000000000001";
const RECORD: &str = "b3000000-0000-4000-8000-000000000001";
/// An incident episode nobody created.
const NO_RECORD: &str = "b3000000-0000-4000-8000-000000000009";

/// A database holding a project with one incident episode and one person, and a `PgService` over
/// it.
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
            r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId") VALUES ('{RECORD}', 1, '{PROJECT}', 'Checkout outage', '{STATE}')"#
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

/// One entry as it is stored: its event type, text, folded text, colour, person, AI run, chat
/// message and time.
type Entry = (
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    Option<Value>,
    String,
);

/// The feed entries written, in the order they were written.
async fn entries(pool: &PgPool) -> Result<Vec<Entry>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "incidentEpisodeFeedEventType", "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor",
            "userId"::text, NULL::text, "savedFromChatMessage"::jsonb,
            to_char("postedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
           FROM "IncidentEpisodeFeed" ORDER BY "createdAt", "_id""#,
    )
    .fetch_all(pool)
    .await
}

/// What `createIncidentEpisodeFeedItem` writes: Blue500 and now unless told otherwise, the person
/// the entry is by, and the chat message it was saved from.
#[tokio::test]
async fn an_entry_is_written_as_node_writes_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let before = Utc::now();

    let plain = IncidentEpisodeFeedItem::new(
        RECORD,
        PROJECT,
        IncidentEpisodeFeedEventType::EPISODE_CREATED,
        "Created.",
    );
    create_incident_episode_feed_item(&service, plain).await?;
    let at = Utc
        .with_ymd_and_hms(2026, 3, 1, 9, 30, 0)
        .single()
        .ok_or("no such moment")?;
    let saved = json!({"workspaceType": "Slack", "authorName": "Bo"});
    let full = IncidentEpisodeFeedItem::new(
        RECORD,
        PROJECT,
        IncidentEpisodeFeedEventType::PRIVATE_NOTE,
        "Ada posted a note.",
    )
    .more_information("The note.")
    .display_color("#ef4444")
    .user(USER)
    .posted_at(at)
    .saved_from_chat_message(saved.clone());
    create_incident_episode_feed_item(&service, full).await?;

    let written = entries(&pool).await?;
    let [plain, full] = written.as_slice() else {
        return Err(format!("{written:?}").into());
    };
    assert_eq!(
        (
            plain.0.as_str(),
            plain.1.as_str(),
            &plain.2,
            plain.3.as_str(),
            &plain.4,
            &plain.6
        ),
        ("EpisodeCreated", "Created.", &None, "#3b82f6", &None, &None)
    );
    let posted_at = chrono::DateTime::parse_from_rfc3339(&plain.7)?;
    assert!(
        posted_at >= before - chrono::Duration::seconds(1),
        "{posted_at}"
    );
    assert_eq!(
        (
            full.0.as_str(),
            full.1.as_str(),
            full.2.as_deref(),
            full.3.as_str(),
            full.4.as_deref(),
            full.5.as_deref(),
            &full.6,
            full.7.as_str(),
        ),
        (
            "PrivateNote",
            "Ada posted a note.",
            Some("The note."),
            "#ef4444",
            Some(USER),
            None,
            &Some(saved),
            "2026-03-01T09:30:00.000Z",
        )
    );
    Ok(())
}

/// An entry that can't be written is logged and fails nothing - unless its writer asks to hear of
/// it, in Node's words.
#[tokio::test]
async fn an_entry_that_cannot_be_written_fails_its_writer_only_when_asked() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let entry = |record: &str, project: &str, markdown: &str| {
        IncidentEpisodeFeedItem::new(
            record,
            project,
            IncidentEpisodeFeedEventType::EPISODE_CREATED,
            markdown,
        )
    };
    let refusals = [
        (
            entry("", PROJECT, "Created."),
            "Incident Episode ID is required",
        ),
        (entry(RECORD, PROJECT, ""), "Log in markdown is required"),
        (entry(RECORD, "", "Created."), "Project ID is required"),
    ];
    for (item, refusal) in refusals {
        create_incident_episode_feed_item(&service, item.clone()).await?;
        assert_eq!(
            create_incident_episode_feed_item(&service, item.throw_if_not_written()).await,
            Err(DbError::BadData(refusal.to_string()))
        );
    }

    // An incident episode that isn't there: the database refuses the entry.
    let missing = entry(NO_RECORD, PROJECT, "Created.");
    create_incident_episode_feed_item(&service, missing.clone()).await?;
    let refused = create_incident_episode_feed_item(&service, missing.throw_if_not_written()).await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(entries(&pool).await?, Vec::new());
    Ok(())
}

/// The feed's table and event types, as Node names them.
#[test]
fn the_feed_is_named_as_node_names_it() {
    assert_eq!(
        (
            INCIDENT_EPISODE_FEED.table,
            INCIDENT_EPISODE_FEED.record_column,
            INCIDENT_EPISODE_FEED.event_type_column
        ),
        (
            "IncidentEpisodeFeed",
            "incidentEpisodeId",
            "incidentEpisodeFeedEventType"
        )
    );
    assert_eq!(
        IncidentEpisodeFeedEventType::PUBLIC_NOTE_APPROVAL.as_str(),
        "PublicNoteApproval"
    );
}
