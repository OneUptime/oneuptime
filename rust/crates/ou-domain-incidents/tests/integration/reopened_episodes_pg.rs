//! A grouping rule with a reopen window opens an episode again that was resolved a short while
//! ago, when a matching incident or alert arrives. The episode's on-call policies run again then,
//! as those of a new episode do (#17785).

use crate::on_call_world::{
    policies_json, signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, DAN,
    PROJECT,
};
use chrono::{DateTime, Duration, Timelike, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgRow};
use ou_domain_incidents::record_on_call::FollowUpPaging;
use ou_domain_incidents::schedule_math::{
    DailyRestriction, RestrictionTimes, RestrictionType, WallClockTime,
};
use ou_domain_incidents::state::{OnCallRuleKind, OnCallRuleRecord, OnCallRuleWhenToPage};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_workers::execution::{InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{
    register_queue_consumers, ExecutorDeps, JobProcessOutcome, PgQueueBackend,
    RecordOnCallPolicyStarter, WorkerConfig, WorkerRuntime,
};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What a rule groups, and the episodes it opens.
const GROUPED: [(Kind, Kind); 2] = [
    (Kind::Incident, Kind::IncidentEpisode),
    (Kind::Alert, Kind::AlertEpisode),
];

/// A rule that puts everything into one episode, opens it again within half an hour, and runs
/// `policies`. Its alerts leave their pages to the episode.
async fn grouping_rule(w: &OnCallWorld, kind: Kind, policies: &[Uuid], more: Value) -> TestResult {
    let mut rule = json!({
        "projectId": PROJECT,
        "name": "All together",
        "priority": 1,
        "isEnabled": true,
        "enableReopenWindow": true,
        "reopenWindowMinutes": 30,
        "onCallDutyPolicies": policies_json(policies),
    });
    if kind == Kind::Alert {
        rule["suppressAlertNotifications"] = json!(true);
    }
    for (column, value) in more.as_object().into_iter().flatten() {
        rule[column] = value.clone();
    }
    w.create_row(&format!("{}GroupingRule", kind.table()), rule)
        .await?;
    Ok(())
}

/// The episode an incident or alert is in.
async fn episode_of(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Uuid> {
    let (members, episode, member) = match kind {
        Kind::Incident => ("IncidentEpisodeMember", "incidentEpisodeId", "incidentId"),
        _ => ("AlertEpisodeMember", "alertEpisodeId", "alertId"),
    };
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{episode}" FROM "{members}" WHERE "{member}" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(record)
    .fetch_one(&w.pool)
    .await?)
}

/// A record like the others of its rule, and the episode it is in.
async fn one_more(w: &OnCallWorld, kind: Kind) -> TestResult<(Uuid, Uuid)> {
    let record = w.open(kind, Severity::Critical, &[]).await?;
    let episode = episode_of(w, kind, record).await?;
    w.settle().await;
    Ok((record, episode))
}

async fn resolve(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult {
    w.move_to(kind, record, State::Resolved, &signed_in(DAN))
        .await?;
    w.settle().await;
    Ok(())
}

/// The runs about the episode, oldest first: each policy, and where its run stands.
async fn runs(w: &OnCallWorld, kind: Kind, episode: Uuid) -> TestResult<Vec<(String, String)>> {
    let runs = w.runs(kind, episode).await?;
    Ok(runs
        .into_iter()
        .map(|run| (run.policy, run.status))
        .collect())
}

fn owned(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter()
        .map(|(policy, status)| (policy.to_string(), status.to_string()))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_that_is_opened_again_pages_again_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    for (kind, episodes) in GROUPED {
        grouping_rule(&w, kind, &[policy], json!({})).await?;
        let (_, episode) = one_more(&w, kind).await?;
        assert_eq!(w.wait_for_people(episodes, episode, 1).await?, ["Ada"]);
        resolve(&w, episodes, episode).await?;

        let (again, same) = one_more(&w, kind).await?;
        assert_eq!(same, episode, "{kind:?}");
        assert_eq!(
            w.wait_for_people(episodes, episode, 2).await?,
            ["Ada", "Ada"],
            "{kind:?}"
        );
        w.settle().await;
        let twice = owned(&[
            ("Payments", "Execution Completed"),
            ("Payments", "Executing"),
        ]);
        assert_eq!(runs(&w, episodes, episode).await?, twice, "{kind:?}");
        // The page is the episode's: the record that had it opened again starts nothing itself.
        assert!(w.runs(kind, again).await?.is_empty(), "{kind:?}");

        // Another one joins the episode while it is open.
        let (_, same) = one_more(&w, kind).await?;
        assert_eq!(same, episode, "{kind:?}");
        assert_eq!(runs(&w, episodes, episode).await?, twice, "{kind:?}");
        // Nobody answers, so the next level is paged.
        w.run_job(6).await?;
        assert_eq!(
            w.wait_for_people(episodes, episode, 3).await?,
            ["Ada", "Ada", "Bob"],
            "{kind:?}"
        );
    }
    Ok(())
}

/// What makes a rule find an episode flapping: three alerts within a quarter of an hour.
fn three_in_a_quarter() -> Value {
    json!({
        "enableFlappingDetection": true,
        "flappingAlertCountThreshold": 3,
        "flappingWindowMinutes": 15,
        "flappingCooldownMinutes": 20,
    })
}

async fn is_flapping(w: &OnCallWorld, episode: Uuid) -> TestResult<bool> {
    Ok(
        sqlx::query_scalar(r#"SELECT "isFlapping" FROM "AlertEpisode" WHERE "_id" = $1"#)
            .bind(episode)
            .fetch_one(&w.pool)
            .await?,
    )
}

/// As if twenty minutes had passed since the last alert joined its episode.
async fn calm_time_passes(w: &OnCallWorld) -> TestResult {
    let passed = r#"UPDATE "AlertEpisodeMember" SET "addedAt" = "addedAt" - interval '20 minutes'"#;
    run_sql(w, passed).await
}

/// An episode stops to flap when it is resolved, and its feed says so. Opened again after a calm
/// time, it pages again and tells its owners (#20537).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_that_flapped_pages_again_after_a_calm_time_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 5)]).await?;
    let episodes = Kind::AlertEpisode;
    grouping_rule(&w, Kind::Alert, &[policy], three_in_a_quarter()).await?;
    let (_, episode) = one_more(&w, Kind::Alert).await?;
    assert_eq!(w.wait_for_people(episodes, episode, 1).await?, ["Ada"]);
    for _ in 0..2 {
        one_more(&w, Kind::Alert).await?;
    }
    assert!(is_flapping(&w, episode).await?);

    resolve(&w, episodes, episode).await?;
    let has_ended: bool = sqlx::query_scalar(
        r#"SELECT NOT "isFlapping" AND "flappingResolvedAt" = "resolvedAt"
           FROM "AlertEpisode" WHERE "_id" = $1"#,
    )
    .bind(episode)
    .fetch_one(&w.pool)
    .await?;
    assert!(has_ended);
    let told: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "AlertEpisodeFeed"
           WHERE "alertEpisodeId" = $1 AND "alertEpisodeFeedEventType" = 'EpisodeUpdated'
             AND "feedInfoInMarkdown" LIKE '%Flapping%' ORDER BY "postedAt", "createdAt""#,
    )
    .bind(episode)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        told,
        [
            "⚠️ **Flapping detected** — 3 alerts arrived within 15 minutes.",
            "✅ **Flapping stabilized** — Episode #1 resolved and is no longer flapping.",
        ]
    );

    calm_time_passes(&w).await?;
    let (_, same) = one_more(&w, Kind::Alert).await?;
    assert_eq!(same, episode);
    assert_eq!(
        w.wait_for_people(episodes, episode, 2).await?,
        ["Ada", "Ada"]
    );
    assert!(!is_flapping(&w, episode).await?);
    let are_owners_told: bool = sqlx::query_scalar(
        r#"SELECT NOT "isOwnerNotified" FROM "AlertEpisodeStateTimeline"
           WHERE "alertEpisodeId" = $1 ORDER BY "startsAt" DESC LIMIT 1"#,
    )
    .bind(episode)
    .fetch_one(&w.pool)
    .await?;
    assert!(
        are_owners_told,
        "they are told by the next run of their job"
    );
    Ok(())
}

/// The mark that a resolved episode still has keeps back no page: a server may have written it at
/// the moment another one resolved the episode. The same when the rule looks for it no more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mark_left_on_a_resolved_episode_keeps_back_no_page_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 5)]).await?;
    let episodes = Kind::AlertEpisode;
    grouping_rule(&w, Kind::Alert, &[policy], three_in_a_quarter()).await?;
    let (_, episode) = one_more(&w, Kind::Alert).await?;
    for (looks_for_it, paged) in [(true, 2), (false, 3)] {
        let rule =
            format!(r#"UPDATE "AlertGroupingRule" SET "enableFlappingDetection" = {looks_for_it}"#);
        run_sql(&w, &rule).await?;
        resolve(&w, episodes, episode).await?;
        calm_time_passes(&w).await?;
        let mark = r#"UPDATE "AlertEpisode" SET "isFlapping" = TRUE,
                      "flappingDetectedAt" = now() - interval '1 hour'"#;
        run_sql(&w, mark).await?;

        let (_, same) = one_more(&w, Kind::Alert).await?;
        assert_eq!(same, episode);
        let people = w.wait_for_people(episodes, episode, paged).await?;
        assert_eq!(people.len(), paged, "looks for it: {looks_for_it}");
    }
    Ok(())
}

/// More alerts join right behind the one that opened the episode again, and make it flap, before
/// its policies were started: they run all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn alerts_right_behind_a_reopening_keep_back_no_page_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 5)]).await?;
    let episodes = Kind::AlertEpisode;
    grouping_rule(&w, Kind::Alert, &[policy], three_in_a_quarter()).await?;
    let (_, episode) = one_more(&w, Kind::Alert).await?;
    resolve(&w, episodes, episode).await?;
    let (again, _) = one_more(&w, Kind::Alert).await?;
    w.wait_for_people(episodes, episode, 2).await?;
    w.settle().await;
    let written = w.runs(episodes, episode).await?;
    assert_eq!(written.len(), 2, "{written:?}");
    let not_yet = format!(r#"DELETE FROM "{RUNS}" WHERE "_id" = '{}'"#, written[1].id);
    run_sql(&w, &not_yet).await?;

    let (_, same) = one_more(&w, Kind::Alert).await?;
    assert_eq!(same, episode);
    assert!(is_flapping(&w, episode).await?);
    assert_eq!(w.runs(episodes, episode).await?.len(), 1);
    let alerts = find_table("Alert").ok_or("no such table")?;
    let create = CreateBy::new(PgRow::new(), InteractionProps::root());
    w.service
        .go_on_with_create(alerts, again, create, Value::Null)
        .await?;
    assert_eq!(w.runs(episodes, episode).await?.len(), 2);
    Ok(())
}

async fn resolved_at(
    w: &OnCallWorld,
    kind: Kind,
    episode: Uuid,
) -> TestResult<Option<DateTime<Utc>>> {
    let read = format!(
        r#"SELECT "resolvedAt" FROM "{}" WHERE "_id" = $1"#,
        kind.table()
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(read))
        .bind(episode)
        .fetch_one(&w.pool)
        .await?)
}

/// An episode was resolved when it first came into a resolved state, also when it moves on from
/// there to a state of the project's own (#20553). Opened and resolved again, it is since then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_that_moves_on_from_resolved_keeps_its_time_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (kind, episodes) in GROUPED {
        grouping_rule(&w, kind, &[], json!({})).await?;
        let closed = json!({
            "projectId": PROJECT, "name": "Closed", "slug": "closed", "color": "#64748b", "order": 5
        });
        let states = format!("{}State", kind.table());
        let closed = w.create_row(&states, closed).await?;
        let (_, episode) = one_more(&w, kind).await?;
        resolve(&w, episodes, episode).await?;
        let first = resolved_at(&w, episodes, episode).await?;
        assert!(first.is_some(), "{kind:?}");

        let (timeline, episode_column, state_column) = episodes.state_timeline();
        let change = json!({
            "projectId": PROJECT, episode_column: episode, state_column: closed
        });
        w.create_row_as(timeline, change, &signed_in(DAN)).await?;
        w.settle().await;
        assert_eq!(
            w.state_of(episodes, episode).await?,
            Some(closed),
            "{kind:?}"
        );
        assert_eq!(resolved_at(&w, episodes, episode).await?, first, "{kind:?}");

        let (_, same) = one_more(&w, kind).await?;
        assert_eq!(same, episode, "{kind:?}");
        assert_eq!(resolved_at(&w, episodes, episode).await?, None, "{kind:?}");
        resolve(&w, episodes, episode).await?;
        assert!(
            resolved_at(&w, episodes, episode).await? > first,
            "{kind:?}"
        );
    }
    Ok(())
}

/// A person moves an episode on and never back, whatever the request says of itself: only a grouping
/// rule opens one again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_does_not_open_an_episode_again_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (kind, episodes) in GROUPED {
        grouping_rule(&w, kind, &[], json!({})).await?;
        let (_, episode) = one_more(&w, kind).await?;
        resolve(&w, episodes, episode).await?;

        let (timeline, episode_column, state_column) = episodes.state_timeline();
        let created = episodes.state(State::Created);
        let back = PgRow::from_iter([
            ("projectId".to_string(), json!(PROJECT)),
            (episode_column.to_string(), json!(episode)),
            (state_column.to_string(), json!(created)),
        ]);
        let mut back = CreateBy::new(back, signed_in(DAN));
        let by_a_rule = ("isGroupingRuleReopen".to_string(), json!(true));
        back.misc_data_props.extend([by_a_rule]);
        let timeline = find_table(timeline).ok_or("no such table")?;
        let refused = w.service.create_with(timeline, back).await.err();
        assert!(
            matches!(&refused, Some(DbError::BadData(why)) if why.contains("cannot transition to")),
            "{kind:?}: {refused:?}"
        );
        assert_eq!(
            w.state_of(episodes, episode).await?,
            Some(episodes.state(State::Resolved)),
            "{kind:?}"
        );
    }
    Ok(())
}

/// An episode that flaps tells its owners nothing more when it is opened again, and pages nobody
/// more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_that_flaps_does_not_page_again_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 5)]).await?;
    let episodes = Kind::AlertEpisode;
    grouping_rule(&w, Kind::Alert, &[policy], three_in_a_quarter()).await?;
    let (_, episode) = one_more(&w, Kind::Alert).await?;
    resolve(&w, episodes, episode).await?;
    one_more(&w, Kind::Alert).await?;
    assert_eq!(
        w.wait_for_people(episodes, episode, 2).await?,
        ["Ada", "Ada"]
    );
    resolve(&w, episodes, episode).await?;

    let (_, same) = one_more(&w, Kind::Alert).await?;
    assert_eq!(same, episode);
    let (state, is_flapping): (Uuid, bool) = sqlx::query_as(
        r#"SELECT "currentAlertStateId", "isFlapping" FROM "AlertEpisode" WHERE "_id" = $1"#,
    )
    .bind(episode)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!((state, is_flapping), (episodes.state(State::Created), true));
    w.run_job(0).await?;
    w.settle().await;
    assert_eq!(
        runs(&w, episodes, episode).await?,
        owned(&[
            ("Payments", "Execution Completed"),
            ("Payments", "Execution Completed"),
        ])
    );
    assert_eq!(w.people_notified(episodes, episode).await?, ["Ada", "Ada"]);
    Ok(())
}

/// The policies that the project's on-call rules add to the episode wait as their rule says, the
/// second time too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_of_a_rule_waits_for_working_hours_again_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 5)]).await?;
    let search = w.policy("Search", &[(&[CAT], 5)]).await?;
    // Hours that begin in two hours, whenever the test runs.
    let hour = |hours: i64| (Utc::now() + Duration::hours(hours)).hour();
    let hours = RestrictionTimes {
        restriction_type: RestrictionType::Daily,
        day_restriction_times: Some(DailyRestriction {
            start_time: WallClockTime::new(hour(2), 0, 0),
            end_time: WallClockTime::new(hour(4), 0, 0),
        }),
        weekly_restriction_times: Vec::new(),
    };
    for ((kind, episodes), rules) in GROUPED.into_iter().zip([
        OnCallRuleKind::IncidentEpisode,
        OnCallRuleKind::AlertEpisode,
    ]) {
        let both = [payments, search];
        let rule = w
            .on_call_rule(
                episodes,
                "Office",
                "Working Hours",
                Severity::Critical,
                &both,
            )
            .await?;
        w.store
            .upsert_on_call_rule(OnCallRuleRecord {
                id: rule.to_string(),
                project_id: PROJECT.to_string(),
                kind: rules,
                name: "Office".to_string(),
                is_enabled: true,
                when_to_page: OnCallRuleWhenToPage::WorkingHours,
                working_hours: Some(hours.clone()),
                working_hours_timezone: Some("UTC".to_string()),
                working_hours_holiday_calendar_id: None,
                ai_hold_time_in_minutes: None,
                on_call_duty_policy_ids: both.iter().map(Uuid::to_string).collect(),
            })
            .await?;
        // The grouping rule names one of them itself: that one pages at once.
        grouping_rule(&w, kind, &[payments], json!({})).await?;

        let (_, episode) = one_more(&w, kind).await?;
        assert_eq!(w.wait_for_people(episodes, episode, 1).await?, ["Ada"]);
        resolve(&w, episodes, episode).await?;
        w.run_job(0).await?;
        w.settle().await;
        one_more(&w, kind).await?;
        assert_eq!(
            w.wait_for_people(episodes, episode, 2).await?,
            ["Ada", "Ada"],
            "{kind:?}"
        );
        w.settle().await;
        let mut now = runs(&w, episodes, episode).await?;
        now.sort();
        assert_eq!(
            now,
            owned(&[
                ("Payments", "Executing"),
                ("Payments", "Execution Completed"),
                ("Search", "Execution Completed"),
                ("Search", "Waiting"),
            ]),
            "{kind:?}"
        );
    }
    Ok(())
}

/// A server that stops after it opened the episode again, and before its policies ran, leaves that
/// to whichever server goes on with the record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_stopped_before_the_pages_makes_up_for_them_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 5)]).await?;
    for (kind, episodes) in GROUPED {
        grouping_rule(&w, kind, &[policy], json!({})).await?;
        let (first, episode) = one_more(&w, kind).await?;
        resolve(&w, episodes, episode).await?;
        let (again, _) = one_more(&w, kind).await?;
        w.wait_for_people(episodes, episode, 2).await?;
        w.settle().await;
        let (joined, _) = one_more(&w, kind).await?;

        // As if the server had stopped before it wrote the run.
        let written = w.runs(episodes, episode).await?;
        assert_eq!(written.len(), 2, "{written:?}");
        sqlx::query(r#"DELETE FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#)
            .bind(written[1].id)
            .execute(&w.pool)
            .await?;
        let paged_before = w.people_notified(episodes, episode).await?.len();
        for (record, runs_then) in [(first, 1), (joined, 1), (again, 2), (again, 2)] {
            let table = find_table(kind.table()).ok_or("no such table")?;
            let create = CreateBy::new(PgRow::new(), InteractionProps::root());
            w.service
                .go_on_with_create(table, record, create, Value::Null)
                .await?;
            let now = runs(&w, episodes, episode).await?;
            assert_eq!(now.len(), runs_then, "{kind:?}: {now:?}");
        }
        assert!(w.runs(kind, again).await?.is_empty(), "{kind:?}");
        let people = w
            .wait_for_people(episodes, episode, paged_before + 1)
            .await?;
        assert_eq!(people.len(), paged_before + 1, "{kind:?}: {people:?}");
        w.settle().await;
    }
    Ok(())
}

const RUNS: &str = "OnCallDutyPolicyExecutionLog";

/// A failure that keeps policies of an episode from starting: the statement that brings it about,
/// and the one that ends it.
fn failures(episodes: Kind, policy: Uuid) -> [[String; 2]; 2] {
    let rules = format!("{}OnCallRule", episodes.table());
    [
        // The run of one of them cannot be written.
        [
            format!(
                r#"CREATE TRIGGER refuse BEFORE INSERT ON "{RUNS}" FOR EACH ROW
                   WHEN (NEW."{}" IS NOT NULL AND NEW."onCallDutyPolicyId" = '{policy}')
                   EXECUTE FUNCTION refuse()"#,
                episodes.triggered_by()
            ),
            format!(r#"DROP TRIGGER refuse ON "{RUNS}""#),
        ],
        // The rules that may add some cannot be read.
        [
            format!(r#"ALTER TABLE "{rules}" RENAME TO "RulesOutOfReach""#),
            format!(r#"ALTER TABLE "RulesOutOfReach" RENAME TO "{rules}""#),
        ],
    ]
}

async fn run_sql(w: &OnCallWorld, sql: &str) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(&w.pool)
        .await?;
    Ok(())
}

async fn world_that_refuses() -> TestResult<Option<OnCallWorld>> {
    let world = OnCallWorld::new().await?;
    if let Some(w) = &world {
        let refuse = r#"CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
                        $$ BEGIN RAISE EXCEPTION 'the connection was lost'; END $$"#;
        run_sql(w, refuse).await?;
    }
    Ok(world)
}

/// Whether the alert's feed says that its pages were left to its episode.
async fn says_it_is_quiet(w: &OnCallWorld, alert: Uuid) -> TestResult<bool> {
    let feed = w.feed(Kind::Alert, alert).await?;
    Ok(feed
        .iter()
        .any(|entry| entry.contains("Alert notifications suppressed")))
}

/// Where the policies of an episode that is opened again cannot be started, the record pages for
/// itself, an alert too. The job that follows on the record starts them, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_pages_for_itself_when_its_episode_cannot_pg() -> TestResult {
    let w = ou_testkit::or_skip!(world_that_refuses().await?);
    let payments = w.policy("Payments", &[(&[ADA], 5)]).await?;
    let search = w.policy("Search", &[(&[CAT], 5)]).await?;
    let own = w.policy("Checkout", &[(&[BOB], 5)]).await?;
    let follow_up = FollowUpPaging::new(
        w.pool.clone(),
        Arc::clone(&w.service),
        RecordFeeds::default(),
        w.run_feed.clone(),
    );
    for (kind, episodes) in GROUPED {
        grouping_rule(&w, kind, &[payments, search], json!({})).await?;
        let first = w.open(kind, Severity::Critical, &[own]).await?;
        let episode = episode_of(&w, kind, first).await?;
        w.settle().await;
        let is_quiet = kind == Kind::Alert;
        assert_eq!(w.runs(kind, first).await?.is_empty(), is_quiet, "{kind:?}");
        let mut paged = 2;
        for [fail, work_again] in failures(episodes, payments) {
            resolve(&w, episodes, episode).await?;
            let mut people = w.people_notified(episodes, episode).await?;
            people.sort();
            assert_eq!(people, repeated(["Ada", "Cat"], paged / 2), "{kind:?}");

            run_sql(&w, &fail).await?;
            let again = w.open(kind, Severity::Critical, &[own]).await?;
            assert_eq!(episode_of(&w, kind, again).await?, episode, "{kind:?}");
            w.settle().await;
            assert_eq!(w.people_notified(kind, again).await?, ["Bob"], "{fail}");
            if kind == Kind::Alert {
                assert!(!says_it_is_quiet(&w, again).await?, "{fail}");
            }
            let start = async || {
                follow_up
                    .start_policies_for_record(kind.table(), PROJECT, again)
                    .await
            };
            let failed = start().await;
            assert!(failed.is_err(), "{fail}");

            run_sql(&w, &work_again).await?;
            paged += 2;
            for _ in 0..2 {
                start().await?;
                w.wait_for_people(episodes, episode, paged).await?;
                w.settle().await;
                let mut people = w.people_notified(episodes, episode).await?;
                people.sort();
                assert_eq!(people, repeated(["Ada", "Cat"], paged / 2), "{fail}");
                assert_eq!(w.people_notified(kind, again).await?, ["Bob"], "{fail}");
            }
        }
    }
    Ok(())
}

/// Each of `people` as often as `times`, by name.
fn repeated(people: [&str; 2], times: usize) -> Vec<String> {
    people
        .into_iter()
        .flat_map(|person| std::iter::repeat_n(person.to_string(), times))
        .collect()
}

/// An episode that cannot be opened again stays resolved and pages nobody: its alert pages for
/// itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_whose_episode_stays_resolved_pages_for_itself_pg() -> TestResult {
    let w = ou_testkit::or_skip!(world_that_refuses().await?);
    let payments = w.policy("Payments", &[(&[ADA], 5)]).await?;
    let own = w.policy("Checkout", &[(&[BOB], 5)]).await?;
    let episodes = Kind::AlertEpisode;
    grouping_rule(&w, Kind::Alert, &[payments], json!({})).await?;
    let first = w.open(Kind::Alert, Severity::Critical, &[own]).await?;
    let episode = episode_of(&w, Kind::Alert, first).await?;
    w.settle().await;
    resolve(&w, episodes, episode).await?;

    let refuse = r#"CREATE TRIGGER refuse BEFORE INSERT ON "AlertEpisodeStateTimeline"
                    FOR EACH ROW EXECUTE FUNCTION refuse()"#;
    run_sql(&w, refuse).await?;
    let again = w.open(Kind::Alert, Severity::Critical, &[own]).await?;
    w.settle().await;
    assert_eq!(episode_of(&w, Kind::Alert, again).await?, episode);
    assert_eq!(w.people_notified(Kind::Alert, again).await?, ["Bob"]);
    assert!(!says_it_is_quiet(&w, again).await?);
    assert_eq!(w.people_notified(episodes, episode).await?, ["Ada"]);
    Ok(())
}

/// Another server's worker, which takes the follow-up jobs of `w`.
async fn worker_of(w: &OnCallWorld, queue: Arc<PgQueueBackend>) -> TestResult<WorkerRuntime> {
    let env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let owners =
        OwnerNotificationDispatcher::with_default_jobs(Arc::new(InMemoryOwnerProbeRunner::new()));
    let worker = WorkerRuntime::new(
        WorkerConfig::from_env(&env),
        queue,
        Arc::new(InMemoryCronLeaseStore::new()),
        cache.clone(),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(owners),
    );
    worker.open_boot_gate();
    let paging = FollowUpPaging::new(
        w.pool.clone(),
        Arc::clone(&w.service),
        RecordFeeds::default(),
        OnCallRunFeedRelay::default(),
    );
    let deps = ExecutorDeps::new(w.pool.clone(), Arc::clone(&w.service), cache)
        .with_env(env)
        .with_on_call_policy_starter(Arc::new(paging));
    register_queue_consumers(&worker, &deps);
    Ok(worker)
}

/// The same when the server stops as well, right after it opened the episode again: the job that
/// goes on with the alert has it page for itself, and does not say that it is quiet once the
/// episode's policies start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_whose_server_stopped_pages_for_itself_when_its_episode_cannot_pg() -> TestResult {
    let w = ou_testkit::or_skip!(world_that_refuses().await?);
    let queue = Arc::new(PgQueueBackend::new(w.pool.clone()));
    queue.ensure_schema().await?;
    let worker = worker_of(&w, queue).await?;
    let payments = w.policy("Payments", &[(&[ADA], 5)]).await?;
    let own = w.policy("Checkout", &[(&[BOB], 5)]).await?;
    let episodes = Kind::AlertEpisode;
    grouping_rule(&w, Kind::Alert, &[payments], json!({})).await?;
    let first = w.open(Kind::Alert, Severity::Critical, &[own]).await?;
    let episode = episode_of(&w, Kind::Alert, first).await?;
    w.settle().await;
    resolve(&w, episodes, episode).await?;
    let again = w.open(Kind::Alert, Severity::Critical, &[own]).await?;
    w.wait_for_people(episodes, episode, 2).await?;
    w.settle().await;
    assert!(says_it_is_quiet(&w, again).await?);

    // As if the server had stopped before it came to the pages.
    let written = w.runs(episodes, episode).await?;
    assert_eq!(written.len(), 2, "{written:?}");
    for sql in [
        format!(r#"DELETE FROM "{RUNS}" WHERE "_id" = '{}'"#, written[1].id),
        format!(r#"DELETE FROM "AlertFeed" WHERE "alertId" = '{again}'"#),
        format!(r#"UPDATE "Alert" SET "onCallPoliciesStartedAt" = NULL WHERE "_id" = '{again}'"#),
        format!(
            r#"DELETE FROM "ou_jobs"
               WHERE "queue" = 'RecordCreatedFollowUp'
                 AND "idempotency_key" IS DISTINCT FROM 'record-created-follow-up:Alert:{again}'"#
        ),
        r#"UPDATE "ou_jobs"
           SET "payload" = "payload" #- '{data,isQuiet}', "available_at" = NOW()
           WHERE "queue" = 'RecordCreatedFollowUp'"#
            .to_string(),
    ] {
        run_sql(&w, &sql).await?;
    }
    let [fail, work_again] = &failures(episodes, payments)[0];
    let job = async || {
        run_sql(&w, r#"UPDATE "ou_jobs" SET "available_at" = NOW()"#).await?;
        let ran = worker
            .process_next_job(QueueName::RecordCreatedFollowUp)
            .await
            .map_err(|err| err.to_string())?;
        w.settle().await;
        match ran {
            Some(JobProcessOutcome::OneOff { succeeded, .. }) => TestResult::Ok(succeeded),
            other => Err(format!("{other:?}").into()),
        }
    };
    run_sql(&w, fail).await?;
    let paged_before = w.people_notified(episodes, episode).await?.len();
    assert!(!job().await?, "a policy is left to start");
    assert_eq!(w.people_notified(Kind::Alert, again).await?, ["Bob"]);

    run_sql(&w, work_again).await?;
    assert!(job().await?);
    w.run_job(0).await?;
    let people = w
        .wait_for_people(episodes, episode, paged_before + 1)
        .await?;
    assert_eq!(people.len(), paged_before + 1, "{people:?}");
    assert_eq!(w.people_notified(Kind::Alert, again).await?, ["Bob"]);
    assert!(!says_it_is_quiet(&w, again).await?);
    Ok(())
}
