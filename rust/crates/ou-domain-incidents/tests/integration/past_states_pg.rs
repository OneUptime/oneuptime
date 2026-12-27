//! A state that a record was in earlier, added to its timeline once that was over, is part of its
//! history (#20942): the record is in another one. So no owner and no status page subscriber is told
//! that it is in this one, and its feed and its channels say what was added. States that follow each
//! other at once are all told, and so is one of an earlier time that the record is still in.

use crate::corrected_starts_pg::{at, states, went_through};
use crate::incidents_rules_maintenance_pg::run_domain_job;
use crate::on_call_world::{run_sql, signed_in, Kind, TestResult, ADA, PROJECT};
use crate::state_moves_pg::{Record, World, RECORDS};
use crate::states_in_order_pg::{add, between, world};
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_workers::user_notifications::{
    EVENT_ALERT_EPISODE_STATE_CHANGED, EVENT_ALERT_STATE_CHANGED,
    EVENT_INCIDENT_EPISODE_STATE_CHANGED, EVENT_INCIDENT_STATE_CHANGED,
    EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED,
};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use std::sync::Arc;
use uuid::Uuid;

/// The job that tells the owners of such a record which state it is in now, and the setting of
/// those who hear of it.
fn owners_notice(of: Record) -> (&'static str, &'static str) {
    match of {
        Record::Of(Kind::Incident) => (
            "IncidentOwner:SendStateChangeEmail",
            EVENT_INCIDENT_STATE_CHANGED,
        ),
        Record::Of(Kind::Alert) => ("AlertOwner:SendStateChangeEmail", EVENT_ALERT_STATE_CHANGED),
        Record::Of(Kind::IncidentEpisode) => (
            "IncidentEpisodeOwner:SendStateChangeEmail",
            EVENT_INCIDENT_EPISODE_STATE_CHANGED,
        ),
        Record::Of(Kind::AlertEpisode) => (
            "AlertEpisodeOwner:SendStateChangeEmail",
            EVENT_ALERT_EPISODE_STATE_CHANGED,
        ),
        Record::Event => (
            "ScheduledMaintenanceOwner:SendStateChangeEmail",
            EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED,
        ),
    }
}

/// A project with a chat, in which Ada is emailed of the states of what she owns.
struct Told {
    w: World,
    channels: Arc<RecordedChannels>,
}

impl Told {
    async fn new() -> TestResult<Option<Self>> {
        let Some(w) = world().await? else {
            return Ok(None);
        };
        let channels = Arc::new(RecordedChannels::default());
        w.0.chats
            .fill(Arc::clone(&channels) as Arc<dyn WorkspaceMessaging>);
        let mut sql = format!(
            r#"INSERT INTO "UserNotificationEmailRollupSetting" ("version", "projectId", "userId", "isEnabled")
               VALUES (1, '{PROJECT}', '{ADA}', false);"#
        );
        for of in RECORDS {
            let (_, event) = owners_notice(of);
            sql.push_str(&format!(
                r#"INSERT INTO "UserNotificationSetting" ("version", "projectId", "userId", "eventType", "alertByEmail")
                   VALUES (1, '{PROJECT}', '{ADA}', '{event}', true);"#
            ));
        }
        run_sql(&w.0.pool, sql).await?;
        Ok(Some(Self { w, channels }))
    }

    /// Makes Ada the owner of a record. She has heard of its states so far, and so have its
    /// channels.
    async fn own(&self, of: Record, record: Uuid) -> TestResult {
        let (table, column) = (of.table(), of.timeline().1);
        let owner = format!(
            r#"INSERT INTO "{table}OwnerUser" ("version", "projectId", "{column}", "userId")
               VALUES (1, '{PROJECT}', '{record}', '{ADA}')"#
        );
        run_sql(&self.w.0.pool, owner).await?;
        self.emailed(of).await?;
        self.channels.take();
        Ok(())
    }

    /// Runs the job that tells the owners of such records: the states that the subjects of Ada's
    /// emails name, "[Resolved Incident #1] - Checkout down" among them, in the order of their
    /// names.
    async fn emailed(&self, of: Record) -> TestResult<Vec<String>> {
        let w = &self.w.0;
        w.settle().await;
        w.mail.empty();
        run_domain_job(&w.workers(), owners_notice(of).0).await?;
        let mut states = Vec::new();
        for (person, subject) in w.mail.sent() {
            assert_eq!(person, "ada", "{subject}");
            let state = subject.trim_start_matches('[').split(' ').next();
            states.push(state.unwrap_or_default().to_string());
        }
        states.sort();
        Ok(states)
    }

    /// What the channels heard since the last look: each about the record.
    fn posted(&self, record: Uuid) -> Vec<String> {
        let posted = self.channels.take().into_iter();
        posted
            .map(|post| {
                assert_eq!(post.record.id, record.to_string(), "{}", post.markdown);
                post.markdown
            })
            .collect()
    }

    /// What the feed of the record says last.
    async fn said_last(&self, of: Record, record: Uuid) -> TestResult<String> {
        let (table, column) = (of.table(), of.timeline().1);
        let entry = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "feedInfoInMarkdown" FROM "{table}Feed" WHERE "{column}" = $1
               ORDER BY "postedAt" DESC, "createdAt" DESC LIMIT 1"#
        )));
        Ok(entry.bind(record).fetch_one(&self.w.0.pool).await?)
    }

    /// The line of `state` on the timeline of the record, as it is kept.
    async fn line(&self, of: Record, record: Uuid, state: Uuid) -> TestResult<Value> {
        let (timeline, record_column, state_column) = of.timeline();
        let line = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT to_jsonb(line) FROM "{timeline}" AS line
               WHERE "{record_column}" = $1 AND "{state_column}" = $2"#
        )));
        let line = line.bind(record).bind(state);
        Ok(line.fetch_one(&self.w.0.pool).await?)
    }
}

/// Ada adds a state to the history of a record that is in its last one: it held from 9:45 to 10:00.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_state_that_was_over_as_it_was_added_is_told_as_history() -> TestResult {
    let told = ou_testkit::or_skip!(Told::new().await?);
    for of in RECORDS {
        let (state, name) = between(of);
        let (record, _) = went_through(&told.w, of, [0, 30, 60]).await?;
        told.own(of, record).await?;
        add(&told.w, of, record, (state, 45), &signed_in(ADA)).await?;

        assert!(told.emailed(of).await?.is_empty(), "{of:?}");
        let line = told.line(of, record, state).await?;
        assert_eq!(line["isOwnerNotified"], json!(true), "{of:?}");
        // Alerts are on no status page.
        if let Some(status) = line.get("subscriberNotificationStatus") {
            assert_eq!(status, "Skipped", "{of:?}");
            let why = line["subscriberNotificationStatusMessage"].as_str();
            let says_why =
                why.is_some_and(|why| why.contains("was over already when it was added"));
            assert!(says_why, "{of:?}: {why:?}");
        }

        let mut said = told.posted(record);
        assert_eq!(said.len(), 1, "{of:?}: {said:?}");
        said.push(told.said_last(of, record).await?);
        for said in said {
            for part in [
                format!("Added **{name}** to the history of "),
                "from Mar 2, 2026, 9:45 AM UTC to Mar 2, 2026, 10:00 AM UTC".to_string(),
            ] {
                assert!(said.contains(&part), "{of:?}: {said}");
            }
        }
    }
    Ok(())
}

/// A record moves on twice before the job that tells its owners runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn states_that_follow_each_other_at_once_are_both_told() -> TestResult {
    let told = ou_testkit::or_skip!(Told::new().await?);
    for of in RECORDS {
        let [_, next, last] = states(of);
        let record = told.w.open(of, &[]).await?;
        told.own(of, record).await?;
        for (state, _) in [next, last] {
            told.w.move_to(of, record, state).await?;
        }

        let mut both = [next.1, last.1];
        both.sort_unstable();
        assert_eq!(told.emailed(of).await?, both, "{of:?}");
        let posted = told.posted(record);
        let [first, second] = posted.as_slice() else {
            return Err(format!("{of:?}: {posted:?}").into());
        };
        for (said, (_, name)) in [(first, next), (second, last)] {
            assert!(said.contains(&format!("to **{name}**")), "{of:?}: {said}");
        }
    }
    Ok(())
}

/// Ada writes down half an hour late that a record is in its next state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_earlier_state_that_a_record_is_still_in_is_told_as_any() -> TestResult {
    let told = ou_testkit::or_skip!(Told::new().await?);
    for of in RECORDS {
        let [_, (state, name), _] = states(of);
        let record = told.w.open(of, &[]).await?;
        told.own(of, record).await?;
        let (timeline, record_column, _) = of.timeline();
        let (opened_at, pool) = (at(0).to_rfc3339(), &told.w.0.pool);
        let opened_earlier = format!(
            r#"UPDATE "{timeline}" SET "startsAt" = '{opened_at}' WHERE "{record_column}" = '{record}'"#
        );
        run_sql(pool, opened_earlier).await?;
        add(&told.w, of, record, (state, 30), &signed_in(ADA)).await?;

        let line = told.line(of, record, state).await?;
        let status = &line["subscriberNotificationStatus"];
        assert_ne!(status, "Skipped", "{of:?}");
        assert_eq!(told.emailed(of).await?, [name], "{of:?}");
        let posted = told.posted(record);
        let is_told = |said: &String| said.contains(&format!("to **{name}**"));
        assert!(
            posted.len() == 1 && posted.iter().all(is_told),
            "{posted:?}"
        );
    }
    Ok(())
}
