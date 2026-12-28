//! Incident episode feed writes through [`RecordFeeds`], over a real PostgreSQL holding the Node
//! release's schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`),
//! covering DB columns, error handling, and workspace posting.

use chrono::{TimeZone, Utc};
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord, WorkspaceUpdateKind};
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::incident_episode_feed::{IncidentEpisodeFeedEventType, INCIDENT_EPISODE_FEED};
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::DashboardUrl;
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

/// What `RecordFeeds` writes for an incident episode: Blue500 and now unless told otherwise, the
/// person the entry is by, the chat message it was saved from, and workspace posting.
#[tokio::test]
async fn an_entry_is_written_as_node_writes_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let channels = Arc::new(RecordedChannels::default());
    let feeds = RecordFeeds::new(DashboardUrl::default(), Arc::clone(&channels) as _);
    let record = WorkspaceRecord::new(PROJECT, WorkspaceEventType::IncidentEpisode, RECORD);
    let before = Utc::now();

    let plain = RecordEntry::new(
        IncidentEpisodeFeedEventType::EPISODE_CREATED.as_str(),
        "Created.",
    );
    assert!(feeds.write(&service, &record, plain).await);
    let at = Utc
        .with_ymd_and_hms(2026, 3, 1, 9, 30, 0)
        .single()
        .ok_or("no such moment")?;
    let saved = json!({"workspaceType": "Slack", "authorName": "Bo"});
    let full = RecordEntry::new(
        IncidentEpisodeFeedEventType::PRIVATE_NOTE.as_str(),
        "Ada posted a note.",
    )
    .more_information(Some("The note.".to_string()))
    .color("#ef4444")
    .by_user(USER)
    .at(at)
    .saved_from(saved.clone())
    .posted();
    assert!(feeds.write(&service, &record, full).await);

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
    let posted = channels.posted();
    assert_eq!(posted.len(), 1);
    assert_eq!(
        posted[0].update_kinds,
        Some(vec![WorkspaceUpdateKind::PrivateNotes])
    );
    Ok(())
}

/// An entry that can't be written is logged and fails nothing via `write` - unless its writer uses
/// `write_checked`.
#[tokio::test]
async fn an_entry_that_cannot_be_written_fails_its_writer_only_when_asked() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let feeds = RecordFeeds::default();
    let refusals = [
        (
            WorkspaceRecord::new(PROJECT, WorkspaceEventType::IncidentEpisode, ""),
            "Created.",
            "A feed item needs its incidentEpisodeId.",
        ),
        (
            WorkspaceRecord::new(PROJECT, WorkspaceEventType::IncidentEpisode, RECORD),
            "",
            "A feed item needs its feedInfoInMarkdown.",
        ),
        (
            WorkspaceRecord::new("", WorkspaceEventType::IncidentEpisode, RECORD),
            "Created.",
            "A feed item needs its projectId.",
        ),
    ];
    for (record, markdown, refusal) in refusals {
        let entry = RecordEntry::new(
            IncidentEpisodeFeedEventType::EPISODE_CREATED.as_str(),
            markdown,
        );
        assert!(!feeds.write(&service, &record, entry.clone()).await);
        assert_eq!(
            feeds.write_checked(&service, &record, entry).await,
            Err(DbError::BadData(refusal.to_string()))
        );
    }

    // An incident episode that isn't there: the database refuses the entry.
    let missing = WorkspaceRecord::new(PROJECT, WorkspaceEventType::IncidentEpisode, NO_RECORD);
    let entry = RecordEntry::new(
        IncidentEpisodeFeedEventType::EPISODE_CREATED.as_str(),
        "Created.",
    );
    assert!(!feeds.write(&service, &missing, entry.clone()).await);
    let refused = feeds.write_checked(&service, &missing, entry).await;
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
