//! Jobs that BullMQ wrote for a Node.js release, and what a server makes of them.

use super::*;
use crate::queue_backends::PgQueueBackend;
use crate::test_helpers::{seed_row, test_deps};
use chrono::Duration;
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, WorkspaceEventType, WorkspaceRecord,
};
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
        let deps = test_deps(pool.clone()).with_valkey(Arc::clone(&self.valkey));
        let queue = Arc::new(PgQueueBackend::new(pool.clone()));
        Cutover {
            prefix: self.prefix.clone(),
            ..Cutover::new(deps, queue)
        }
    }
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

    // Left are the job a worker is still at, the run that one had begun, and what PostgreSQL has
    // by itself: the schedule and the sleeping run.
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
            "Workflow:repeat:d724799d249befa3da50e6321ab78725",
            "Workflow:repeat:d724799d249befa3da50e6321ab78725:1798110600000",
        ]
    );
    assert_eq!(node.ids_in("Telemetry:active").await?, ["logs-running"]);

    // Another start, and the server's own next look, find nothing more.
    server.look().await?;
    node.server(&pool).look().await?;
    assert_eq!(queued(&pool).await?, jobs);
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

    let mut server = Cutover::new(test_deps(pool.clone()), Arc::clone(&queue) as _);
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
    let server = Cutover::new(test_deps(pool.clone()), queue);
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
