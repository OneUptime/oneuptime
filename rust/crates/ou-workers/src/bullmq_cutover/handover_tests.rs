//! Jobs that BullMQ wrote for a Node.js release, and what a server makes of them.

use super::*;
use crate::queue_backends::PgQueueBackend;
use crate::test_helpers::{seed_row, test_deps};
use async_trait::async_trait;
use chrono::Duration;
use fred::interfaces::ClientLike;
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, WorkspaceEventType, WorkspaceRecord,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;

type TestError = Box<dyn std::error::Error>;
type TestResult = Result<(), TestError>;

/// What BullMQ 5.76.2, the one of the last Node.js release, left in Valkey of a few jobs: each key
/// but those of its events, without the prefix. One worker had died over a job of telemetry and
/// one of a workflow, another was at work on `logs-running`, and `logs-failed-once` waited to be
/// run again.
const RECORDED: &str = include_str!("../../tests/fixtures/node_bullmq_jobs.json");

/// The job made of the run of a workflow that waits in it, but for when it was due: `ou-workflow`
/// tests that it reads the run off this.
const HANDED_OVER_RUN: &str =
    include_str!("../../tests/fixtures/node_workflow_run_handed_over.json");

/// What every id in them begins with.
const IDS: &str = "0a5a4bd1-0d0e-4b4e-9f3a";

/// The Valkey of a Node.js release that stopped with these jobs in its queues, with a prefix and
/// ids of its own.
struct NodeValkey {
    valkey: Arc<ValkeyCacheBackend>,
    prefix: String,
    ids: String,
}

impl NodeValkey {
    async fn with_recorded_jobs(url: &str) -> Result<Self, TestError> {
        let own = Uuid::new_v4().to_string();
        let ids = own.rsplit_once('-').ok_or("an id has parts")?.0.to_string();
        let node = Self {
            valkey: Arc::new(ValkeyCacheBackend::connect(url).await?),
            prefix: format!("test-node-{ids}"),
            ids,
        };
        let recorded: BTreeMap<String, Value> =
            serde_json::from_str(&RECORDED.replace(IDS, &node.ids))?;
        let now = json!(Utc::now().timestamp_millis().to_string());
        for (key, entry) in recorded {
            let value = &entry["value"];
            let (command, written): (&str, Vec<Value>) = match entry["type"].as_str() {
                Some("hash") => {
                    let fields = value.as_object().into_iter().flatten();
                    let fields = fields.flat_map(|(name, value)| {
                        let is_age = name == "timestamp";
                        [
                            json!(name),
                            if is_age { now.clone() } else { value.clone() },
                        ]
                    });
                    ("HSET", fields.collect())
                }
                Some("list") => ("RPUSH", value.as_array().cloned().unwrap_or_default()),
                Some("zset") => {
                    let pairs = value.as_array().map(Vec::as_slice).unwrap_or_default();
                    let pairs = pairs.chunks(2).flat_map(|pair| pair.iter().rev().cloned());
                    ("ZADD", pairs.collect())
                }
                _ => ("SET", vec![value.clone()]),
            };
            let mut arguments = vec![command.to_string()];
            arguments.extend(written.iter().filter_map(Value::as_str).map(str::to_string));
            // Gone by itself in ten minutes, if the test is stopped.
            let script = "redis.call(ARGV[1], KEYS[1], unpack(ARGV, 2)) \
                          return redis.call('PEXPIRE', KEYS[1], 600000)";
            let _: i64 = node
                .valkey
                .client()
                .eval(script, vec![node.key(&key)], arguments)
                .await?;
        }
        Ok(node)
    }

    fn key(&self, of: &str) -> String {
        format!("{}:{of}", self.prefix)
    }

    /// The id recorded with this end.
    fn id(&self, end: &str) -> String {
        format!("{}-1f{end:0>10}", self.ids)
    }

    /// The ids in the list or sorted set `of` of a queue.
    async fn ids_in(&self, of: &str) -> Result<Vec<String>, TestError> {
        let script = "if redis.call('TYPE', KEYS[1]).ok == 'list' then \
                      return redis.call('LRANGE', KEYS[1], 0, -1) end \
                      return redis.call('ZRANGE', KEYS[1], 0, -1)";
        let client = self.valkey.client();
        Ok(client
            .eval(script, vec![self.key(of)], Vec::<String>::new())
            .await?)
    }

    /// The names of the keys that are left, but for what a queue has besides its jobs.
    async fn jobs_left(&self) -> Result<Vec<String>, TestError> {
        let mut keys: Vec<String> = self
            .valkey
            .client()
            .eval(
                "return redis.call('KEYS', ARGV[1])",
                Vec::<String>::new(),
                vec![self.key("*")],
            )
            .await?;
        let own = self.key("");
        for key in &mut keys {
            *key = key.replace(&own, "").replace(&self.ids, IDS);
        }
        keys.retain(|key| {
            let last = key.rsplit(':').next().unwrap_or_default();
            !["id", "marker", "meta", "pc", "repeat"].contains(&last)
        });
        keys.sort();
        Ok(keys)
    }

    /// A server that looks for these jobs.
    fn server(&self, pool: &PgPool) -> Cutover {
        self.server_with(pool, &[], &Arc::default())
    }

    /// One that runs the scheduled `jobs` as well, and hands the workflows' schedules to
    /// `workflows`.
    fn server_with(
        &self,
        pool: &PgPool,
        jobs: &[(&str, &str)],
        workflows: &Arc<HandedOver>,
    ) -> Cutover {
        let deps = test_deps(pool.clone()).with_valkey(Arc::clone(&self.valkey));
        let queue = Arc::new(PgQueueBackend::new(pool.clone()));
        let jobs = jobs.iter().map(|(name, schedule)| {
            let runs_by = (QueueName::Worker, (*schedule).to_string());
            ((*name).to_string(), runs_by)
        });
        let schedules = Schedules {
            jobs: jobs.collect(),
            workflows: Arc::clone(workflows) as _,
        };
        Cutover {
            prefix: self.prefix.clone(),
            ..Cutover::new(deps, queue, Some(schedules))
        }
    }

    /// Writes a schedule of `queue` as BullMQ does, with the job of its next run.
    async fn schedule(
        &self,
        queue: &str,
        (name, pattern): (&str, &str),
        due_at: DateTime<Utc>,
    ) -> TestResult {
        let script = "local schedules, ms = KEYS[1] .. ':repeat', ARGV[4] \
                      local next_run = 'repeat:' .. ARGV[1] .. ':' .. ms \
                      redis.call('ZADD', schedules, ms, ARGV[1]) \
                      redis.call('HSET', schedules .. ':' .. ARGV[1], 'name', ARGV[2], 'pattern', ARGV[3]) \
                      redis.call('ZADD', KEYS[1] .. ':delayed', ms * 4096, next_run) \
                      redis.call('HSET', KEYS[1] .. ':' .. next_run, 'name', ARGV[2], 'data', '{}') \
                      for _, key in ipairs({ schedules, schedules .. ':' .. ARGV[1], KEYS[1] .. ':delayed', KEYS[1] .. ':' .. next_run }) do \
                        redis.call('PEXPIRE', key, 600000) \
                      end \
                      return 1";
        let key = name.replace(':', "-");
        let due_at = due_at.timestamp_millis().to_string();
        let arguments = [&key, name, pattern, &due_at].map(str::to_string).to_vec();
        let client = self.valkey.client();
        let _: i64 = client
            .eval(script, vec![self.key(queue)], arguments)
            .await?;
        Ok(())
    }

    /// The schedules left in the queues that had any, and what else is left of them.
    async fn schedules_left(&self) -> Result<Vec<String>, TestError> {
        let mut left = self.jobs_left().await?;
        left.retain(|key| key.contains(":repeat:"));
        for queue in [
            "Worker",
            "WorkerCritical",
            "WorkerNotifications",
            "Workflow",
        ] {
            left.extend(self.ids_in(&format!("{queue}:repeat")).await?);
            let waiting = self.ids_in(&format!("{queue}:delayed")).await?;
            left.extend(waiting.into_iter().filter(|id| id.starts_with("repeat:")));
        }
        Ok(left)
    }
}

/// The workflows' schedules that a server was handed: the workflow, its cron expression and when it
/// was to run next.
#[derive(Debug, Default)]
struct HandedOver {
    schedules: Mutex<Vec<(String, String, DateTime<Utc>)>>,
    /// Whether they cannot be kept, as while the database is away.
    is_down: Mutex<bool>,
}

#[async_trait]
impl WorkflowSchedules for HandedOver {
    async fn take_over(
        &self,
        workflow_id: &str,
        schedule: &str,
        due_at: DateTime<Utc>,
    ) -> Result<(), HandlerError> {
        if *self.is_down.lock() {
            return Err(HandlerError::Failed("the database is away".to_string()));
        }
        let taken = (workflow_id.to_string(), schedule.to_string(), due_at);
        self.schedules.lock().push(taken);
        Ok(())
    }
}

/// A time to the millisecond, as BullMQ keeps it, `minutes` from now.
fn minutes_from_now(minutes: i64) -> DateTime<Utc> {
    let at = Utc::now() + Duration::minutes(minutes);
    DateTime::from_timestamp_millis(at.timestamp_millis()).unwrap_or(at)
}

/// Writes alerts of `project` that say nothing of their creates: each id, and how many minutes ago
/// it was created.
async fn seed_alerts(pool: &PgPool, project: &str, alerts: &[(&str, i64)]) -> TestResult {
    let state =
        json!({ "name": "Created", "color": "#ef4444", "order": 1, "isCreatedState": true });
    let state = seed_row(pool, project, "AlertState", state).await?;
    let severity = json!({ "name": "High", "color": "#ef4444", "order": 1 });
    let severity = seed_row(pool, project, "AlertSeverity", severity).await?;
    for (id, minutes) in alerts {
        let row = json!({
            "_id": id,
            "title": "Payments fail",
            "currentAlertStateId": state,
            "alertSeverityId": severity,
            "createdAt": Utc::now() - Duration::minutes(*minutes),
        });
        seed_row(pool, project, "Alert", row).await?;
    }
    Ok(())
}

/// A database with the project, workflow and runs the jobs are of, and the alert whose create was
/// not finished; the run that waits has this status.
async fn database_of(node: &NodeValkey, pool: &PgPool, waiting: &str) -> TestResult {
    PgQueueBackend::new(pool.clone()).ensure_schema().await?;
    let project = node.id("1");
    seed_row(
        pool,
        &project,
        "Project",
        json!({ "_id": project, "name": "One" }),
    )
    .await?;
    let workflow = node.id("a1");
    let row = json!({ "_id": workflow, "name": "Order" });
    seed_row(pool, &project, "Workflow", row).await?;
    for (run, status) in [("c0", "Running"), ("c1", waiting), ("c2", "Waiting")] {
        let row = json!({
            "_id": node.id(run), "workflowId": workflow, "workflowStatus": status, "logs": "",
        });
        seed_row(pool, &project, "WorkflowLog", row).await?;
    }
    seed_alerts(pool, &project, &[(&node.id("e1"), 5)]).await
}

/// The jobs in PostgreSQL's queue: the queue and what the job holds, by its key.
async fn queued(pool: &PgPool) -> Result<BTreeMap<String, (String, Value)>, sqlx::Error> {
    let rows: Vec<(String, String, Value)> =
        sqlx::query_as(r#"SELECT "idempotency_key", "queue", "payload" FROM "ou_jobs""#)
            .fetch_all(pool)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(key, queue, payload)| (key, (queue, payload)))
        .collect())
}

#[tokio::test]
async fn jobs_that_a_node_release_left_go_on_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let url = ou_testkit::or_skip!(std::env::var("OU_TEST_VALKEY_URL").ok());
    let node = NodeValkey::with_recorded_jobs(&url).await?;
    database_of(&node, &pool, "Scheduled").await?;

    let mut server = node.server(&pool);
    server.look().await?;
    let jobs = queued(&pool).await?;

    let project = node.id("1");
    let key_of = |kind, end| {
        record_created_follow_up_key(&WorkspaceRecord::new(project.as_str(), kind, node.id(end)))
            .unwrap_or_default()
    };
    let run = node.id("c1");
    let (alert, episode) = (node.id("e1"), node.id("f1"));
    let state = format!("node:RecordCreatedFollowUp:record-state-change-follow-up-alert-{alert}-x");
    let members =
        format!("node:RecordCreatedFollowUp:episode-members-added-post-alert-{episode}-y");
    let mut expected = vec![
        (
            key_of(WorkspaceEventType::Alert, "e1"),
            "RecordCreatedFollowUp",
        ),
        (
            key_of(WorkspaceEventType::Incident, "e2"),
            "RecordCreatedFollowUp",
        ),
        (state.clone(), "RecordCreatedFollowUp"),
        (members, "RecordCreatedFollowUp"),
        (run.clone(), "Workflow"),
        ("node:Telemetry:logs-waiting".into(), "Telemetry"),
        ("node:Telemetry:syslog-waiting".into(), "Telemetry"),
        ("node:Telemetry:logs-failed-once".into(), "Telemetry"),
        ("node:Telemetry:logs-killed".into(), "Telemetry"),
    ];
    expected.sort();
    let found: Vec<(String, &str)> = jobs
        .iter()
        .map(|(key, (queue, _))| (key.clone(), queue.as_str()))
        .collect();
    assert_eq!(found, expected);

    // The consumers of these two queues read Node's jobs as they are.
    assert_eq!(
        jobs[&state].1,
        json!({
            "jobName": "RecordStateChangeFollowUp",
            "data": {
                "recordType": "Alert", "recordId": alert, "projectId": project, "alertId": alert,
            },
        })
    );
    let logs = &jobs["node:Telemetry:logs-waiting"].1;
    assert_eq!(logs["jobName"], "ProcessTelemetry");
    assert_eq!(logs["data"]["type"], "logs");
    assert_eq!(
        logs["data"]["bodyKey"],
        format!("telemetry:body:{}", node.id("b1"))
    );
    // The workflow's runner reads a run in its own words.
    let mut handed_over = jobs[&run].1.clone();
    let due_at = handed_over["dueAt"].take();
    let due_at = DateTime::parse_from_rfc3339(due_at.as_str().unwrap_or_default())?;
    assert!(Utc::now() - due_at.to_utc() < Duration::minutes(5));
    let mut expected: Value = serde_json::from_str(&HANDED_OVER_RUN.replace(IDS, &node.ids))?;
    expected["dueAt"] = Value::Null;
    assert_eq!(handed_over, expected);

    // Left are the job a worker is still at, the run that one had begun, and the sleeping run, which
    // PostgreSQL has by itself.
    assert_eq!(
        node.jobs_left().await?,
        [
            "Telemetry:active",
            "Telemetry:logs-running",
            "Telemetry:logs-running:lock",
            "Workflow:0a5a4bd1-0d0e-4b4e-9f3a-1f00000000c0",
            "Workflow:0a5a4bd1-0d0e-4b4e-9f3a-1f00000000c2-resume-1",
            "Workflow:active",
            "Workflow:delayed",
        ]
    );
    assert_eq!(node.ids_in("Telemetry:active").await?, ["logs-running"]);

    // Another start, and the server's own next look, find nothing more.
    server.look().await?;
    node.server(&pool).look().await?;
    assert_eq!(queued(&pool).await?, jobs);
    Ok(())
}

/// The runs queued late, by their keys: what each job holds.
async fn late_runs(pool: &PgPool) -> Result<Vec<(String, Value)>, sqlx::Error> {
    let queued = queued(pool).await?.into_iter();
    let late = queued.filter(|(key, _)| key.starts_with("repeat:"));
    Ok(late.map(|(key, (_, payload))| (key, payload)).collect())
}

/// A time that came while no server ran is one that the queue of a Node.js release still names. A
/// workflow goes on from there. A job of the server itself runs once for it, unless it has run
/// since or runs every minute.
#[tokio::test]
async fn what_was_due_while_no_server_ran_is_run_for_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let url = ou_testkit::or_skip!(std::env::var("OU_TEST_VALKEY_URL").ok());
    let node = NodeValkey::with_recorded_jobs(&url).await?;
    database_of(&node, &pool, "Scheduled").await?;
    let (passed, before) = (minutes_from_now(-10), minutes_from_now(-20));
    let to_come = minutes_from_now(10);
    let weekly = ("Test:Weekly", "21 31 8 * * 1");
    let has_run = ("Test:HasRun", "0 8 * * *");
    let not_yet = ("Test:NotYet", "0 9 * * *");
    let every_minute = ("Test:EveryMinute", "40 * * * * *");
    let elsewhere = ("Test:Elsewhere", "0 8 * * *");
    for (queue, schedule, due_at) in [
        ("Worker", weekly, passed),
        // Another one of the same job, as from before its schedule was changed.
        ("WorkerCritical", weekly, before),
        ("WorkerNotifications", has_run, passed),
        ("WorkerCritical", not_yet, to_come),
        ("Worker", every_minute, passed),
        ("Worker", elsewhere, passed),
    ] {
        node.schedule(queue, schedule, due_at).await?;
    }
    sqlx::query(
        r#"INSERT INTO "ou_scheduled_job_runs"
               ("job_name", "attempted_at", "outcome", "updated_at")
           VALUES ('Test:HasRun', $1, 'success', NOW()), ('Test:Weekly', $2, 'success', NOW())"#,
    )
    .bind(minutes_from_now(-9))
    .bind(minutes_from_now(-60 * 24 * 7))
    .execute(&pool)
    .await?;

    let jobs = [weekly, has_run, not_yet, every_minute];
    let handed_over = Arc::<HandedOver>::default();
    node.server_with(&pool, &jobs, &handed_over).look().await?;

    let late = late_runs(&pool).await?;
    let expected = json!({
        "jobName": "Test:Weekly", "isScheduledRun": true, "isLate": true, "data": {},
        "dueAt": passed.to_rfc3339(),
    });
    let key = format!("repeat:Test:Weekly:{}", passed.timestamp_millis());
    assert_eq!(late, [(key, expected)]);
    let recorded = DateTime::from_timestamp_millis(1_798_110_600_000).ok_or("a time")?;
    let workflow = (node.id("a1"), "*/5 * * * *".to_string(), recorded);
    assert_eq!(
        *handed_over.schedules.lock(),
        std::slice::from_ref(&workflow)
    );
    // Another process may run the job that this one does not know.
    let next_run = format!("repeat:Test-Elsewhere:{}", passed.timestamp_millis());
    let left = [
        "Worker:repeat:Test-Elsewhere".to_string(),
        format!("Worker:{next_run}"),
        "Test-Elsewhere".to_string(),
        next_run,
    ];
    assert_eq!(node.schedules_left().await?, left);

    // Another server finds nothing to run for, also once the job is over and gone.
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&pool)
        .await?;
    node.server_with(&pool, &jobs, &handed_over).look().await?;
    assert_eq!(late_runs(&pool).await?, []);
    assert_eq!(*handed_over.schedules.lock(), [workflow]);
    Ok(())
}

/// While a server of a Node.js release still runs, its schedules are its own. One that cannot be
/// kept here yet stays in its queue for the next look, and keeps no other back.
#[tokio::test]
async fn a_schedule_is_left_where_it_is_until_it_can_be_taken_over() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let url = ou_testkit::or_skip!(std::env::var("OU_TEST_VALKEY_URL").ok());
    // A database of its own: a worker there is one of any test's.
    let node = NodeValkey::with_recorded_jobs(&format!("{url}/13")).await?;
    database_of(&node, &pool, "Scheduled").await?;
    let daily = ("Test:Daily", "0 8 * * *");
    node.schedule("Worker", daily, minutes_from_now(-10))
        .await?;
    let is_named = async |name: &str| -> TestResult {
        let client = CustomCommand::new_static("CLIENT", ClusterHash::Random, false);
        let named = vec!["SETNAME".to_string(), name.to_string()];
        let _: () = node.valkey.client().custom(client, named).await?;
        Ok(())
    };

    let handed_over = Arc::new(HandedOver {
        is_down: Mutex::new(true),
        ..HandedOver::default()
    });
    let mut server = node.server_with(&pool, &[daily], &handed_over);
    is_named("bull:V29ya2Zsb3c=:w:18.7.6").await?;
    let before = node.schedules_left().await?;
    server.look().await?;
    assert_eq!(node.schedules_left().await?, before);
    assert_eq!(late_runs(&pool).await?, []);

    is_named("").await?;
    let error = server.look().await.err().ok_or("the workflow's was kept")?;
    assert_eq!(error.message(), "the database is away");
    assert_eq!(late_runs(&pool).await?.len(), 1);
    let left = node.schedules_left().await?;
    assert!(
        left.iter().all(|key| !key.contains("Test-Daily")),
        "{left:?}"
    );
    assert_eq!(left.len(), 4, "{left:?}");

    *handed_over.is_down.lock() = false;
    server.look().await?;
    assert_eq!(handed_over.schedules.lock().len(), 1);
    assert_eq!(node.schedules_left().await?, Vec::<String>::new());
    assert_eq!(late_runs(&pool).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_job_whose_server_stopped_over_it_is_taken_up_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let url = ou_testkit::or_skip!(std::env::var("OU_TEST_VALKEY_URL").ok());
    let node = NodeValkey::with_recorded_jobs(&url).await?;
    // The run was ended while it waited.
    database_of(&node, &pool, "Error").await?;

    let telemetry = NodeQueue {
        client: node.valkey.client(),
        prefix: &node.prefix,
        name: "Telemetry",
    };
    let a_minute_ago = Utc::now() - Duration::seconds(61);
    let (stopped_over, _, _) = telemetry.take(Place::Waiting, 0, a_minute_ago).await?;
    assert_eq!(stopped_over, ["logs-waiting", "syslog-waiting"]);
    let (another_has, _, _) = telemetry.take(Place::Due, 0, Utc::now()).await?;
    assert_eq!(another_has, ["logs-failed-once"]);
    // A Node.js server is still at work on the alert's create: its job is not due.
    let in_an_hour = (Utc::now() + Duration::hours(1)).timestamp_millis() * 0x1000;
    let follow_up = format!("record-created-follow-up-alert-{}", node.id("e1"));
    let _: i64 = node
        .valkey
        .client()
        .eval(
            "return redis.call('ZADD', KEYS[1], ARGV[1], ARGV[2])",
            vec![node.key("RecordCreatedFollowUp:delayed")],
            vec![in_an_hour.to_string(), follow_up],
        )
        .await?;

    node.server(&pool).look().await?;
    let jobs = queued(&pool).await?;
    assert!(jobs.values().all(|(_, payload)| {
        payload["jobName"] != "RecordCreatedFollowUp" || payload["data"]["recordType"] != "Alert"
    }));
    let telemetry = jobs.keys().filter(|key| key.starts_with("node:Telemetry:"));
    let telemetry: Vec<&String> = telemetry.collect();
    assert_eq!(
        telemetry,
        [
            "node:Telemetry:logs-killed",
            "node:Telemetry:logs-waiting",
            "node:Telemetry:syslog-waiting"
        ]
    );
    // What is over is not run again, and gone from Valkey.
    assert!(!jobs.contains_key(&node.id("c1")));
    let left = node.jobs_left().await?;
    assert!(!left.contains(&format!("Workflow:{IDS}-1f00000000c1")));
    assert!(left.contains(&"Telemetry:logs-failed-once".to_string()));
    Ok(())
}

#[tokio::test]
async fn a_record_whose_create_came_to_no_end_is_found_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let queue = Arc::new(PgQueueBackend::new(pool.clone()));
    queue.ensure_schema().await?;
    let project = Uuid::new_v4().to_string();
    let row = json!({ "_id": project, "name": "One" });
    seed_row(&pool, &project, "Project", row).await?;
    let ids = [(); 4].map(|()| Uuid::new_v4().to_string());
    let [unfinished, under_way, old, finished] = &ids;
    let ages = [
        (unfinished.as_str(), 5),
        (under_way, 0),
        (old, 25 * 60),
        (finished, 5),
    ];
    seed_alerts(&pool, &project, &ages).await?;
    let entry = json!({
        "alertId": finished,
        "alertFeedEventType": "AlertCreated",
        "displayColor": "#ef4444",
        "feedInfoInMarkdown": "#### Alert 4 Created",
    });
    seed_row(&pool, &project, "AlertFeed", entry).await?;

    let mut server = Cutover::new(test_deps(pool.clone()), Arc::clone(&queue) as _, None);
    server.look().await?;
    let record = WorkspaceRecord::new(project, WorkspaceEventType::Alert, unfinished.clone());
    let key = record_created_follow_up_key(&record).ok_or("an alert has a follow-up job")?;
    let payload = json!({
        "jobName": "RecordCreatedFollowUp",
        "data": { "recordType": "Alert", "recordId": unfinished },
    });
    let expected = BTreeMap::from([(key, ("RecordCreatedFollowUp".to_string(), payload))]);
    assert_eq!(queued(&pool).await?, expected);

    // A server that looks again does not ask for it a second time, even once the job has run.
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&pool)
        .await?;
    server.look().await?;
    assert!(queued(&pool).await?.is_empty());
    Ok(())
}

/// Makes `pool`'s database one that a Node.js release used until `at`.
async fn node_used_until(pool: &PgPool, at: DateTime<Utc>) -> TestResult {
    sqlx::query(r#"UPDATE "GlobalConfig" SET "createdAt" = $1"#)
        .bind(at - Duration::days(400))
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "ou_schema_migrations" ("name", "timestamp", "appliedAt")
           VALUES ('First1', 1, $1)"#,
    )
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_first_start_that_does_not_find_the_queues_says_so_and_what_to_do() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let queue = Arc::new(PgQueueBackend::new(pool.clone()));
    let server = Cutover::new(test_deps(pool.clone()), queue, None);
    // This server made the database.
    assert_eq!(server.what_is_left(None, false).await?, None);

    node_used_until(&pool, Utc::now()).await?;
    let said = server.what_is_left(None, false).await?.unwrap_or_default();
    assert!(said.contains("VALKEY_HOST is empty"), "{said}");
    assert!(
        said.contains("add ha to COMPOSE_PROFILES and set VALKEY_HOST=valkey"),
        "{said}"
    );
    // And again at every start of the first three days, until a server has read them.
    assert!(server.what_is_left(None, false).await?.is_some());
    record_marker(&pool, NODE_QUEUES_READ, Utc::now()).await?;
    assert_eq!(server.what_is_left(None, false).await?, None);
    Ok(())
}

/// The chart's upgrade notes give a command that shows whether a Node.js release is done with its
/// queues.
#[tokio::test]
async fn the_command_of_the_upgrade_notes_lists_the_queues_that_hold_jobs() -> TestResult {
    let url = ou_testkit::or_skip!(std::env::var("OU_TEST_VALKEY_URL").ok());
    let notes = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../HelmChart/Public/oneuptime/docs/upgrade-notes.md"
    );
    let notes = std::fs::read_to_string(notes)?;
    let (_, script) = notes
        .split_once("valkey-cli EVAL '")
        .ok_or("the notes have the command")?;
    let (script, _) = script.split_once('\'').ok_or("its script ends")?;
    let node = NodeValkey::with_recorded_jobs(&url).await?;
    let prefix = node.key("");
    let script = script
        .replace("bull:", &prefix)
        .replace("q:sub(6,", &format!("q:sub({},", prefix.len() + 1));

    let client = node.valkey.client();
    let nothing = Vec::<String>::new;
    let mut said: Vec<String> = client.eval(&script, nothing(), nothing()).await?;
    said.sort();
    assert_eq!(
        said,
        ["RecordCreatedFollowUp 4", "Telemetry 5", "Workflow 3"]
    );

    // Done with all of them, but for its schedules.
    for key in node.jobs_left().await? {
        let key = node.key(&key.replace(IDS, &node.ids));
        let _: i64 = client
            .eval("return redis.call('DEL', KEYS[1])", vec![key], nothing())
            .await?;
    }
    let said: Vec<String> = client.eval(&script, nothing(), nothing()).await?;
    assert!(said.is_empty(), "{said:?}");
    Ok(())
}

/// Regression for #21809: failed `AuditLogWrite` jobs kept in `bull:AuditLogWrite:failed`
/// for retry on a Node.js release are taken over into PostgreSQL `ou_jobs` on cutover instead
/// of being silently abandoned.
#[tokio::test]
async fn failed_audit_log_write_jobs_are_taken_over_from_valkey() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let url = ou_testkit::or_skip!(std::env::var("OU_TEST_VALKEY_URL").ok());
    PgQueueBackend::new(pool.clone()).ensure_schema().await?;
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("test-audit-cutover-{}", Uuid::new_v4().simple());
    let job_id = "audit-failed-1";
    let row_id = Uuid::now_v7().to_string();
    let project_id = Uuid::new_v4().to_string();
    let payload_json = json!({
        "rows": [{
            "_id": row_id,
            "projectId": project_id,
            "action": "Create"
        }]
    })
    .to_string();
    let now_ms = Utc::now().timestamp_millis().to_string();
    let client = valkey.client();
    let script = r#"
        redis.call('HSET', KEYS[1], 'name', 'AuditLogWrite', 'data', ARGV[1], 'timestamp', ARGV[2])
        redis.call('ZADD', KEYS[2], ARGV[2], ARGV[3])
        redis.call('PEXPIRE', KEYS[1], 600000)
        redis.call('PEXPIRE', KEYS[2], 600000)
        return 1
    "#;
    let _: i64 = client
        .eval(
            script,
            vec![
                format!("{prefix}:AuditLogWrite:{job_id}"),
                format!("{prefix}:AuditLogWrite:failed"),
            ],
            vec![payload_json, now_ms, job_id.to_string()],
        )
        .await?;

    let mut deps = test_deps(pool.clone());
    deps.valkey = Some(Arc::clone(&valkey));
    let queue = Arc::new(PgQueueBackend::new(pool.clone()));
    let mut server = Cutover::new(deps, queue, None);
    server.prefix = prefix.clone();
    server.look().await?;

    let jobs = queued(&pool).await?;
    let expected_key = format!("node:AuditLogWrite:{job_id}");
    let (queued_in, queued_payload) = jobs
        .get(&expected_key)
        .ok_or("AuditLogWrite failed job was not carried over into ou_jobs")?;
    assert_eq!(queued_in, "AuditLogWrite");
    assert_eq!(queued_payload["jobName"], "AuditLogWrite");
    assert_eq!(queued_payload["data"]["rows"][0]["_id"], row_id);
    assert_eq!(queued_payload["data"]["rows"][0]["action"], "Create");

    // Removed from BullMQ's failed set once queued in PostgreSQL.
    let remaining: i64 = client
        .eval(
            "return redis.call('ZCARD', KEYS[1])",
            vec![format!("{prefix}:AuditLogWrite:failed")],
            Vec::<String>::new(),
        )
        .await?;
    assert_eq!(remaining, 0);
    Ok(())
}
