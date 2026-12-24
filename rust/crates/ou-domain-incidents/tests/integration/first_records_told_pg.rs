//! An episode's owners are told of each incident or alert that is added to it, the first one of an
//! episode that was opened empty, or emptied, among them (#18695). Of those it is opened with, the
//! notification that it was opened tells them.

use crate::on_call_world::{run_sql, Kind, OnCallWorld, Severity, TestResult, ADA, PROJECT};
use crate::raised_episodes_pg::{add, episode_of, grouping_rule, Way};
use crate::rules_on_change_pg::object;
use ou_db_pg::{find_table, CreateBy, InteractionProps};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::notices_on_their_way;
use ou_workers::user_notifications::{
    EVENT_ALERT_ADDED_TO_EPISODE, EVENT_INCIDENT_ADDED_TO_EPISODE,
};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// What an episode holds.
const RECORDS: [Kind; 2] = [Kind::Incident, Kind::Alert];

/// Ada is emailed at once of what is added to the episodes she owns.
async fn world() -> TestResult<Option<OnCallWorld>> {
    let Some(w) = OnCallWorld::new().await? else {
        return Ok(None);
    };
    run_sql(
        &w.pool,
        format!(
            r#"INSERT INTO "UserNotificationEmailRollupSetting" ("version", "projectId", "userId", "isEnabled")
               VALUES (1, '{PROJECT}', '{ADA}', false);
               INSERT INTO "UserNotificationSetting" ("version", "projectId", "userId", "eventType", "alertByEmail")
               VALUES (1, '{PROJECT}', '{ADA}', '{EVENT_INCIDENT_ADDED_TO_EPISODE}', true),
                      (1, '{PROJECT}', '{ADA}', '{EVENT_ALERT_ADDED_TO_EPISODE}', true);"#
        ),
    )
    .await?;
    Ok(Some(w))
}

/// Makes Ada an owner of the episode.
async fn own(w: &OnCallWorld, episodes: Kind, episode: Uuid) -> TestResult {
    let (_, episode_column, _) = episodes.state_timeline();
    let row = json!({ "projectId": PROJECT, episode_column: episode, "userId": ADA });
    w.create_row(&format!("{}OwnerUser", episodes.table()), row)
        .await?;
    Ok(())
}

/// Opens an episode with the record in it, as somebody does who picks what goes in.
async fn open_with(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Uuid> {
    let episodes = kind.episode();
    let picked = match kind {
        Kind::Incident => "incidentIdsToAdd",
        _ => "alertIdsToAdd",
    };
    let episode = json!({
        "projectId": PROJECT,
        "title": "Checkout down",
        episodes.severity_column(): episodes.severity(Severity::Low),
    });
    let mut create = CreateBy::new(object(episode), InteractionProps::root());
    create.misc_data_props = object(json!({ picked: [record] }));
    let table = find_table(episodes.table()).ok_or("no such table")?;
    let created = w.service.create_with(table, create).await?;
    let id = created.record.get("_id").and_then(Value::as_str);
    Ok(id.ok_or("no id")?.parse()?)
}

/// Takes the record out of its episode.
async fn take_out(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult {
    let (members, record_column) = kind.membership();
    let member: Uuid = sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{members}" WHERE "{record_column}" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(record)
    .fetch_one(&w.pool)
    .await?;
    w.delete(members, member).await
}

/// Runs the job that tells owners what was added to their episodes: whom it emailed what.
async fn told(w: &OnCallWorld, kind: Kind) -> TestResult<Vec<(String, String)>> {
    let name = match kind {
        Kind::Incident => "IncidentEpisodeOwner:SendIncidentAddedEmail",
        _ => "AlertEpisodeOwner:SendAlertAddedEmail",
    };
    w.settle().await;
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, &w.workers());
    let job = find_job_spec(name, false).ok_or("no such job")?;
    let context = WorkerJobContext::new(name, job.queue, json!({}), JobDeadline::none());
    let before = w.mail.sent().len();
    registry.resolve(job).execute(job, &context).await?;
    notices_on_their_way::finish().await;
    Ok(w.mail.sent().split_off(before))
}

fn to_ada(subject: String) -> Vec<(String, String)> {
    vec![("ada".to_string(), subject)]
}

/// One is added to an episode opened empty, and two at once after that one was taken out again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owners_hear_of_the_first_record_in_an_empty_episode_pg() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    for kind in RECORDS {
        let (episodes, noun) = (kind.episode(), kind.table().to_lowercase());
        let episode = w.open(episodes, Severity::Low, &[]).await?;
        own(&w, episodes, episode).await?;
        assert_eq!(told(&w, kind).await?, [], "{kind:?}");

        let first = w.open(kind, Severity::Low, &[]).await?;
        add(&w, kind, episode, &[first], Way::ByHand).await?;
        let one = format!("[Episode #1] 1 new {noun} added - Checkout down");
        assert_eq!(told(&w, kind).await?, to_ada(one));

        take_out(&w, kind, first).await?;
        let two = [
            w.open(kind, Severity::Low, &[]).await?,
            w.open(kind, Severity::Low, &[]).await?,
        ];
        add(&w, kind, episode, &two, Way::SeveralByHand).await?;
        let both = format!("[Episode #1] 2 new {noun}s added - Checkout down");
        assert_eq!(told(&w, kind).await?, to_ada(both));
        assert_eq!(told(&w, kind).await?, [], "{kind:?}");
    }
    Ok(())
}

/// One episode is opened by hand with a record in it, the other by a grouping rule, which then
/// puts one more in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owners_hear_once_of_what_an_episode_is_opened_with_pg() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    for kind in RECORDS {
        let (episodes, noun) = (kind.episode(), kind.table().to_lowercase());
        let picked = w.open(kind, Severity::Low, &[]).await?;
        let by_hand = open_with(&w, kind, picked).await?;
        assert_eq!(episode_of(&w, kind, picked).await?, by_hand, "{kind:?}");

        let title = json!({ "episodeTitleTemplate": "Checkout storm" });
        grouping_rule(&w, kind, title).await?;
        let grouped = w.open(kind, Severity::Low, &[]).await?;
        w.settle().await;
        let by_rule = episode_of(&w, kind, grouped).await?;
        for episode in [by_hand, by_rule] {
            own(&w, episodes, episode).await?;
        }
        assert_eq!(told(&w, kind).await?, [], "{kind:?}");

        let next = w.open(kind, Severity::Low, &[]).await?;
        w.settle().await;
        assert_eq!(episode_of(&w, kind, next).await?, by_rule, "{kind:?}");
        let one = format!("[Episode #2] 1 new {noun} added - Checkout storm");
        assert_eq!(told(&w, kind).await?, to_ada(one));
    }
    Ok(())
}
