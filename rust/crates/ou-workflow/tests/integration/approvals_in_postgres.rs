//! The approvals that workflows wait for, as every server keeps them in PostgreSQL (#18762): what
//! is asked at the same moment is all listed, one answer counts whichever server takes it, what
//! the Valkey of an older release still holds is taken over with the time it has left, and what is
//! over is deleted.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{SubsecRound, TimeDelta, Utc};
use ou_db_pg::testing::fresh_pool;
use ou_testkit::or_skip;
use ou_workflow::approval_storage::{list_key, request_key};
use ou_workflow::{
    ApprovalDecision, ApprovalRecord, ApprovalStatus, ApprovalStorage, ApprovalStore,
    PgApprovalStorage, WorkflowError,
};
use serde_json::{json, Map};
use sqlx::PgPool;
use tokio::task::JoinSet;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const FIRST: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const SECOND: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const TEN_MINUTES: Duration = Duration::from_secs(10 * 60);

/// What the step `node` of a run asks, which one person can approve within the hour.
fn request(node: &str) -> ApprovalRecord {
    let now = Utc::now().trunc_subsecs(3);
    ApprovalRecord {
        approval_id: format!("run:{node}"),
        project_id: PROJECT.to_string(),
        workflow_id: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee".to_string(),
        workflow_name: Some("Deploy".to_string()),
        workflow_log_id: "run".to_string(),
        node_id: node.to_string(),
        title: "Roll out 1.5".to_string(),
        summary: "To every region".to_string(),
        risk_level: "High".to_string(),
        status: ApprovalStatus::Pending,
        required_approvals: 1,
        received_approvals: 0,
        approver_user_ids: Vec::new(),
        requested_by_user_id: None,
        enforce_separation_of_duties: true,
        plan_fingerprint: "0123456789abcdef".to_string(),
        action_preview: None,
        deep_link_path: None,
        created_at: now,
        expires_at: now + TimeDelta::hours(1),
        decided_at: None,
        decided_by_user_id: None,
        decision_reason: None,
        notified_channels: None,
        messages: Vec::new(),
        revision: 1,
        other_fields: Map::new(),
    }
}

fn answer<'a>(approval_id: &'a str, actor: &'a str, approve: bool) -> ApprovalDecision<'a> {
    ApprovalDecision {
        project_id: PROJECT,
        approval_id,
        actor_user_id: actor,
        approve,
        reason: None,
        plan_fingerprint: None,
    }
}

/// The requests as a server that has just started finds them.
fn server(pool: &PgPool) -> ApprovalStore {
    ApprovalStore::new(Arc::new(PgApprovalStorage::new(pool.clone())))
}

/// The steps whose requests are listed.
async fn listed(pool: &PgPool) -> TestResult<Vec<String>> {
    let requests = server(pool).list_pending(PROJECT, Utc::now(), 500).await?;
    Ok(Vec::from_iter(
        requests.into_iter().map(|request| request.node_id),
    ))
}

/// How long what is kept under `key` still is.
async fn left(pool: &PgPool, key: &str) -> TestResult<Duration> {
    let seconds: f64 = sqlx::query_scalar(
        r#"SELECT EXTRACT(EPOCH FROM "expires_at" - NOW())::float8
           FROM "ou_workflow_approvals" WHERE "key" = $1"#,
    )
    .bind(key)
    .fetch_one(pool)
    .await?;
    Ok(Duration::from_secs_f64(seconds))
}

fn is_about(left: Duration, expected: Duration) -> bool {
    left <= expected && left + Duration::from_secs(60) > expected
}

#[tokio::test]
async fn what_is_asked_at_the_same_moment_is_all_listed() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let steps = |range: std::ops::Range<u32>| {
        BTreeSet::from_iter(range.map(|number| format!("step-{number}")))
    };
    let mut servers = JoinSet::new();
    let ask = |servers: &mut JoinSet<Result<(), WorkflowError>>, step: String| {
        let server = server(&pool);
        servers.spawn(async move { server.create(&request(&step)).await });
    };
    for step in steps(0..20) {
        ask(&mut servers, step);
    }
    while let Some(asked) = servers.join_next().await {
        asked??;
    }
    let waiting = listed(&pool).await?;
    assert_eq!(waiting.len(), 20);
    assert_eq!(BTreeSet::from_iter(waiting.clone()), steps(0..20));

    // All are answered while others are asked: those are listed, and no other.
    for step in waiting {
        let server = server(&pool);
        servers.spawn(async move {
            let id = format!("run:{step}");
            let yes = answer(&id, FIRST, true);
            server.record_decision(&yes, Utc::now()).await.map(|_| ())
        });
    }
    for step in steps(20..30) {
        ask(&mut servers, step);
    }
    while let Some(done) = servers.join_next().await {
        done??;
    }
    assert_eq!(BTreeSet::from_iter(listed(&pool).await?), steps(20..30));
    Ok(())
}

/// The other person is told that they came too late, and with what.
#[tokio::test]
async fn of_two_answers_on_two_servers_one_counts() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let (one, other) = (server(&pool), server(&pool));
    for step in 0..10 {
        let asked = request(&format!("step-{step}"));
        let id = asked.approval_id.as_str();
        one.create(&asked).await?;
        let (yes, no) = (answer(id, FIRST, true), answer(id, SECOND, false));
        let now = Utc::now();
        let answers = tokio::join!(
            one.record_decision(&yes, now),
            other.record_decision(&no, now)
        );
        let (taken, refused) = match answers {
            (Ok(taken), Err(refused)) | (Err(refused), Ok(taken)) => (taken, refused),
            both => return Err(format!("{both:?}").into()),
        };
        let status = taken.status;
        let late = format!("This approval is no longer pending (current status: {status:?}).");
        assert_eq!(refused, WorkflowError::BadData(late));
        assert_eq!(other.get(PROJECT, id).await?, Some(taken));
    }
    assert_eq!(listed(&pool).await?, Vec::<String>::new());
    Ok(())
}

/// Whichever text of a request was changed more often holds, so one that was answered is not asked
/// again, wherever that was.
#[tokio::test]
async fn a_request_in_a_valkey_is_taken_over_with_the_time_it_has_left() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let storage = PgApprovalStorage::new(pool.clone());
    let store = server(&pool);
    let open = request("open");
    let id = open.approval_id.as_str();
    let key = request_key(PROJECT, id);
    let in_valkey = serde_json::to_string(&open)?;
    storage.take_over(&key, &in_valkey, TEN_MINUTES).await?;
    assert_eq!(store.get(PROJECT, id).await?, Some(open.clone()));
    let time = left(&pool, &key).await?;
    assert!(is_about(time, TEN_MINUTES), "{time:?}");

    // It is answered here before another server, which had read it there too, writes it.
    let yes = answer(id, FIRST, true);
    let approved = store.record_decision(&yes, Utc::now()).await?;
    storage.take_over(&key, &in_valkey, TEN_MINUTES).await?;
    assert_eq!(store.get(PROJECT, id).await?, Some(approved));

    // Another was answered there since it was written here.
    let known = request("known");
    let id = known.approval_id.as_str();
    let key = request_key(PROJECT, id);
    store.create(&known).await?;
    let rejected = ApprovalRecord {
        status: ApprovalStatus::Dismissed,
        decided_at: Some(known.created_at),
        decided_by_user_id: Some(SECOND.to_string()),
        revision: known.revision + 1,
        ..known.clone()
    };
    let in_valkey = serde_json::to_string(&rejected)?;
    storage.take_over(&key, &in_valkey, TEN_MINUTES).await?;
    assert_eq!(store.get(PROJECT, id).await?, Some(rejected.clone()));
    let yes = answer(id, FIRST, true);
    let late = store.record_decision(&yes, Utc::now()).await;
    let why = "This approval is no longer pending (current status: Dismissed).";
    assert_eq!(late, Err(WorkflowError::BadData(why.to_string())));
    assert_eq!(listed(&pool).await?, Vec::<String>::new());

    // One whose time is over here is none, however often it was changed.
    sqlx::query(r#"UPDATE "ou_workflow_approvals" SET "expires_at" = NOW() WHERE "key" = $1"#)
        .bind(&key)
        .execute(&pool)
        .await?;
    assert_eq!(store.get(PROJECT, id).await?, None);
    let in_valkey = serde_json::to_string(&known)?;
    storage.take_over(&key, &in_valkey, TEN_MINUTES).await?;
    assert_eq!(store.get(PROJECT, id).await?, Some(known));

    let key = request_key(PROJECT, "run:none");
    storage.take_over(&key, "no request", TEN_MINUTES).await?;
    assert_eq!(store.get(PROJECT, "run:none").await?, None);
    Ok(())
}

#[tokio::test]
async fn of_two_lists_every_request_stays_listed() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let storage = PgApprovalStorage::new(pool.clone());
    let key = list_key(PROJECT);
    for id in ["b", "c"] {
        storage.add_pending_id(PROJECT, id, 60).await?;
    }
    let in_valkey = json!(["b", "a"]).to_string();
    for text in [in_valkey.as_str(), in_valkey.as_str(), "no list"] {
        storage.take_over(&key, text, TEN_MINUTES).await?;
        assert_eq!(storage.get_pending_ids(PROJECT).await?, ["b", "a", "c"]);
    }
    let time = left(&pool, &key).await?;
    assert!(is_about(time, TEN_MINUTES), "{time:?}");

    // Asked again, a request is the newest, and is listed once.
    storage.add_pending_id(PROJECT, "c", 60).await?;
    assert_eq!(storage.get_pending_ids(PROJECT).await?, ["c", "b", "a"]);
    let gone = ["b", "none"].map(str::to_string);
    storage.remove_pending_ids(PROJECT, &gone, 60).await?;
    assert_eq!(storage.get_pending_ids(PROJECT).await?, ["c", "a"]);

    // The newest 500 stay listed.
    let many = Vec::from_iter((0..500).map(|number| number.to_string()));
    let in_valkey = json!(many).to_string();
    storage.take_over(&key, &in_valkey, TEN_MINUTES).await?;
    assert_eq!(storage.get_pending_ids(PROJECT).await?, many);
    storage.add_pending_id(PROJECT, "new", 60).await?;
    let ids = storage.get_pending_ids(PROJECT).await?;
    assert_eq!(ids.len(), 500);
    assert_eq!((ids[0].as_str(), ids[499].as_str()), ("new", "498"));

    // Nothing is left of a list whose time is over.
    sqlx::query(r#"UPDATE "ou_workflow_approvals" SET "expires_at" = NOW() WHERE "key" = $1"#)
        .bind(&key)
        .execute(&pool)
        .await?;
    storage.add_pending_id(PROJECT, "next", 60).await?;
    assert_eq!(storage.get_pending_ids(PROJECT).await?, ["next"]);
    Ok(())
}

#[tokio::test]
async fn what_is_over_is_deleted_with_the_next_request() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    sqlx::query(
        r#"INSERT INTO "ou_workflow_approvals" ("key", "value", "expires_at")
           VALUES ('over', '[]', NOW() - INTERVAL '1 minute'),
                  ('lasts', '[]', NOW() + INTERVAL '1 minute')"#,
    )
    .execute(&pool)
    .await?;
    let asked = request("ask");
    server(&pool).create(&asked).await?;
    let kept: Vec<String> = sqlx::query_scalar(r#"SELECT "key" FROM "ou_workflow_approvals""#)
        .fetch_all(&pool)
        .await?;
    let expected = [
        "lasts".to_string(),
        request_key(PROJECT, &asked.approval_id),
        list_key(PROJECT),
    ];
    assert_eq!(BTreeSet::from_iter(kept), BTreeSet::from(expected));
    Ok(())
}
