//! What asks for a new topic of a record's channels, which says where the record stands (#17653):
//! a save of its title or of its severity, and, of an episode whose title counts its records, one
//! that comes or goes. No other save does.

use crate::on_call_world::{run_sql, Kind, OnCallWorld, Severity, TestResult, PROJECT};
use chrono::{Duration, Utc};
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// The project, and what its records ask of their channels.
struct Topics {
    w: OnCallWorld,
    channels: Arc<RecordedChannels>,
}

impl Topics {
    async fn new() -> TestResult<Option<Self>> {
        let Some(w) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        let channels = Arc::new(RecordedChannels::default());
        w.chats
            .fill(Arc::clone(&channels) as Arc<dyn WorkspaceMessaging>);
        Ok(Some(Self { w, channels }))
    }

    /// The records a new topic was asked for since the last look, once what the server does
    /// behind a request is over.
    async fn asked(&self) -> Vec<String> {
        self.w.settle().await;
        let asked = self.channels.take_topics();
        let mut asked: Vec<String> = asked.into_iter().map(|record| record.id).collect();
        asked.dedup();
        asked
    }
}

/// A maintenance event of tomorrow.
async fn maintenance_event(w: &OnCallWorld) -> TestResult<Uuid> {
    let scheduled = Uuid::new_v4();
    run_sql(
        &w.pool,
        format!(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug",
                   "color", "order", "isScheduledState", "isOngoingState", "isEndedState")
               VALUES ('{scheduled}', 1, '{PROJECT}', 'Scheduled', 'scheduled', '#3b82f6', 1, true, false, false)"#
        ),
    )
    .await?;
    let starts_at = Utc::now() + Duration::days(1);
    let event = json!({
        "projectId": PROJECT,
        "title": "Database upgrade",
        "currentScheduledMaintenanceStateId": scheduled,
        "startsAt": starts_at.to_rfc3339(),
        "endsAt": (starts_at + Duration::hours(1)).to_rfc3339(),
    });
    w.create_row("ScheduledMaintenance", event).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_title_or_severity_asks_for_a_new_topic_and_no_other_edit_does() -> TestResult {
    let topics = ou_testkit::or_skip!(Topics::new().await?);
    let w = &topics.w;
    let mut records = vec![("ScheduledMaintenance", maintenance_event(w).await?, None)];
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        let lower = (kind.severity_column(), kind.severity(Severity::Low));
        records.push((kind.table(), record, Some(lower)));
    }
    for (table, record, severity) in records {
        topics.asked().await;
        let mut in_topic = vec![json!({ "title": "Checkout and login down" })];
        in_topic.extend(severity.map(|(column, severity)| json!({ column: severity })));
        for edit in in_topic {
            w.change(table, record, edit.clone()).await?;
            assert_eq!(topics.asked().await, [record.to_string()], "{table} {edit}");
        }
        w.change(table, record, json!({ "description": "p99 is up" }))
            .await?;
        let asked = topics.asked().await;
        assert!(asked.is_empty(), "{table}: {asked:?}");
    }
    Ok(())
}

/// A record is added to the episode by hand, taken out of it, added again and deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_title_that_counts_asks_for_a_new_topic_as_records_come_and_go() -> TestResult {
    let topics = ou_testkit::or_skip!(Topics::new().await?);
    let w = &topics.w;
    for (member, count) in [
        (Kind::Alert, "alertCount"),
        (Kind::Incident, "incidentCount"),
    ] {
        let kind = member.episode();
        let stays = w.open(member, Severity::Critical, &[]).await?;
        let goes = w.open(member, Severity::Critical, &[]).await?;
        let episode = w.open_episode_of(member, &[stays], &[]).await?;
        let title = format!("Checkout down ({{{{{count}}}}})");
        run_sql(
            &w.pool,
            format!(
                r#"UPDATE "{}" SET "titleTemplate" = '{title}' WHERE "_id" = '{episode}'"#,
                kind.table()
            ),
        )
        .await?;
        topics.asked().await;

        let (members, record_column) = member.membership();
        let (_, episode_column, _) = kind.state_timeline();
        let joins = json!({
            "projectId": PROJECT,
            episode_column: episode,
            record_column: goes,
        });
        let expected = [episode.to_string()];
        let membership = w.create_row(members, joins.clone()).await?;
        assert_eq!(topics.asked().await, expected, "{member:?} added");
        w.delete(members, membership).await?;
        assert_eq!(topics.asked().await, expected, "{member:?} taken out");
        w.create_row(members, joins).await?;
        topics.asked().await;
        w.delete(member.table(), goes).await?;
        assert_eq!(topics.asked().await, expected, "{member:?} deleted");
        let titled: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "title" FROM "{}" WHERE "_id" = $1"#,
            kind.table()
        )))
        .bind(episode)
        .fetch_one(&w.pool)
        .await?;
        assert_eq!(titled, "Checkout down (1)");
    }
    Ok(())
}
