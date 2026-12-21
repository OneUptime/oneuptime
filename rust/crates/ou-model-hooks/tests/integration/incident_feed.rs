//! Incident feed writes through [`RecordFeeds`], over a real PostgreSQL holding the Node
//! release's schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`),
//! covering DB columns, error handling, workspace channel posting, and Created card redrawing.

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceAccount, WorkspaceChannelNameSource,
    WorkspaceChannelsCreated, WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage,
    WorkspaceMessagesOfMany, WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord,
    WorkspaceRecordChannel, WorkspaceType, WorkspaceUpdateKind,
};
use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::incident_feed::{
    FeedApiKeyActor, IncidentFeedEventType, INCIDENT_FEED, UNNAMED_API_KEY_NAME,
};
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::DashboardUrl;
use parking_lot::Mutex;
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

#[derive(Debug, Default)]
struct RecordingMessaging {
    posted: Mutex<Vec<WorkspaceMessage>>,
    refreshed_cards: Mutex<Vec<WorkspaceRecord>>,
}

#[async_trait]
impl WorkspaceMessaging for RecordingMessaging {
    async fn connected_workspaces(&self, _project_id: &str) -> Vec<WorkspaceType> {
        vec![WorkspaceType::Slack]
    }

    async fn account_in_workspace(
        &self,
        _project_id: &str,
        _user_id: &str,
        _workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        None
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.posted.lock().push(message.clone());
        vec![WorkspacePostedMessage::new(
            WorkspaceType::Slack,
            "C-INCIDENT",
            "1700000000.000100",
        )]
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}

    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}
    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}
    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}

    async fn refresh_announcement_card(&self, record: &WorkspaceRecord) {
        self.refreshed_cards.lock().push(record.clone());
    }

    fn refresh_on_call_policy_run_message(&self, _execution_log_id: &str) {}

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}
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

/// What `RecordFeeds` writes for an incident: Blue500 and now unless told otherwise; the person
/// the entry is by, else the project API key - "API key" when it has no name; the AI run and
/// the chat message it tells of; workspace channel posting when `.posted()` is requested; and
/// Created card redrawing when owners/roles/linked alerts change.
#[tokio::test]
async fn an_entry_is_written_as_node_writes_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let messaging = Arc::new(RecordingMessaging::default());
    let feeds = RecordFeeds::new(DashboardUrl::default(), Arc::clone(&messaging) as _);
    let record = WorkspaceRecord::new(PROJECT, WorkspaceEventType::Incident, INCIDENT);
    let before = Utc::now();

    let plain = RecordEntry::new(
        IncidentFeedEventType::ROOT_CAUSE.as_str(),
        "**Root cause**: the cache filled up.",
    );
    assert!(feeds.write(&service, &record, plain).await);

    let at = Utc
        .with_ymd_and_hms(2026, 3, 1, 9, 30, 0)
        .single()
        .ok_or("no such moment")?;
    let saved = json!({"workspaceType": "Slack", "authorName": "Bo"});
    let full = RecordEntry::new(
        IncidentFeedEventType::PRIVATE_NOTE.as_str(),
        "Ada posted a private note.",
    )
    .more_information(Some("The note.".to_string()))
    .color("#ef4444")
    .by_user(USER)
    .by_api_key(FeedApiKeyActor::new(KEY, Some("Jira")))
    .at(at)
    .of_ai_run(RUN)
    .saved_from(saved.clone())
    .posted();
    let posted = feeds.write_and_post_entry(&service, &record, full).await;

    let unnamed_key =
        RecordEntry::new(IncidentFeedEventType::INCIDENT_UPDATED.as_str(), "Updated.")
            .by_api_key(FeedApiKeyActor::new(KEY, None));
    assert!(feeds.write(&service, &record, unnamed_key).await);

    let named_key = RecordEntry::new(
        IncidentFeedEventType::INCIDENT_UPDATED.as_str(),
        "Updated again.",
    )
    .by_api_key(FeedApiKeyActor::new(KEY, Some("Jira")))
    .by_user("");
    assert!(feeds.write(&service, &record, named_key).await);

    // A key with no id names nobody.
    let no_key = RecordEntry::new(
        IncidentFeedEventType::INCIDENT_UPDATED.as_str(),
        "And again.",
    )
    .by_api_key(FeedApiKeyActor::default());
    assert!(feeds.write(&service, &record, no_key).await);

    // An owner-added entry posts under Owners and refreshes the Created announcement card.
    let owner_added = RecordEntry::new(
        IncidentFeedEventType::OWNER_USER_ADDED.as_str(),
        "Added Ada as owner.",
    )
    .posted();
    assert!(feeds.write(&service, &record, owner_added).await);

    let written = entries(&pool).await?;
    let [plain, full, unnamed, named, keyless, _owner] = written.as_slice() else {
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

    let posted = posted.ok_or("expected posted entry")?;
    assert_eq!(posted.feed_id, full.id);
    assert_eq!(posted.messages.len(), 1);
    assert_eq!(posted.messages[0].channel_id, "C-INCIDENT");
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

    // Only the two `.posted()` entries dispatched workspace messages, and `OwnerUserAdded`
    // triggered a Created card refresh.
    let dispatched = messaging.posted.lock().clone();
    assert_eq!(dispatched.len(), 2);
    assert_eq!(
        dispatched[0].update_kinds,
        Some(vec![WorkspaceUpdateKind::PrivateNotes])
    );
    assert_eq!(
        dispatched[1].update_kinds,
        Some(vec![WorkspaceUpdateKind::Owners])
    );
    assert_eq!(messaging.refreshed_cards.lock().as_slice(), &[record]);
    Ok(())
}

/// An entry that can't be written is logged and fails nothing via `write`/`write_and_post_entry` -
/// unless its writer uses `write_checked` (Node's `throwIfNotWritten`). Nothing is posted to
/// workspace channels when writing fails.
#[tokio::test]
async fn an_entry_that_cannot_be_written_fails_its_writer_only_when_asked() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = seeded(&pool).await?;
    let messaging = Arc::new(RecordingMessaging::default());
    let feeds = RecordFeeds::new(DashboardUrl::default(), Arc::clone(&messaging) as _);
    let refusals = [
        (
            WorkspaceRecord::new(PROJECT, WorkspaceEventType::Incident, ""),
            "Created.",
            "A feed item needs its incidentId.",
        ),
        (
            WorkspaceRecord::new(PROJECT, WorkspaceEventType::Incident, INCIDENT),
            "",
            "A feed item needs its feedInfoInMarkdown.",
        ),
        (
            WorkspaceRecord::new("", WorkspaceEventType::Incident, INCIDENT),
            "Created.",
            "A feed item needs its projectId.",
        ),
    ];
    for (record, markdown, refusal) in refusals {
        let entry =
            RecordEntry::new(IncidentFeedEventType::INCIDENT_CREATED.as_str(), markdown).posted();
        assert!(!feeds.write(&service, &record, entry.clone()).await);
        assert_eq!(
            feeds
                .write_and_post_entry(&service, &record, entry.clone())
                .await,
            None
        );
        assert_eq!(
            feeds.write_checked(&service, &record, entry).await,
            Err(DbError::BadData(refusal.to_string()))
        );
    }

    // An incident that isn't there: the database refuses the entry and nothing is posted.
    let missing = WorkspaceRecord::new(PROJECT, WorkspaceEventType::Incident, NO_INCIDENT);
    let entry =
        RecordEntry::new(IncidentFeedEventType::INCIDENT_CREATED.as_str(), "Created.").posted();
    assert!(!feeds.write(&service, &missing, entry.clone()).await);
    assert!(feeds
        .write_checked(&service, &missing, entry)
        .await
        .is_err());
    assert_eq!(entries(&pool).await?, Vec::new());
    assert!(messaging.posted.lock().is_empty());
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
