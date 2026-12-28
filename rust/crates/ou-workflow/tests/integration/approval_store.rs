//! Approval requests kept where every replica finds them, as Node's
//! `WorkflowApprovalStore` keeps them: in Valkey, under Node's keys, in Node's
//! shape, for Node's TTLs, each change written only over the request as it was
//! read. The records, TTLs and lists expected are what Node's own store kept
//! for the same requests and decisions (`fixtures/node_workflow_approval_store.json`,
//! written by Node's store over its in-memory backend).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use fred::prelude::{Client, ClientLike, KeysInterface};
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::ValkeyCacheBackend;
use ou_workflow::approval_storage::{
    ApprovalStorage, InMemoryApprovalStorage, StoredApproval, ValkeyApprovalStorage,
    CACHE_NOT_CONNECTED, CANNOT_SAVE, NOT_A_LIST,
};
use ou_workflow::{ApprovalDecision, ApprovalRecord, ApprovalStatus, ApprovalStore, WorkflowError};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE_STORE: &str = include_str!("../fixtures/node_workflow_approval_store.json");
/// The project of Node's records.
const NODE_PROJECT: &str = "DDDDDDDD-dddd-4ddd-8ddd-dddddddddddd";
const LOG: &str = "FFFFFFFF-ffff-4fff-8fff-ffffffffffff";
const FIRST: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const SECOND: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const MINUTE: i64 = 60_000;

/// `ms` after 2026-01-01T00:00:00Z, when Node's records were made.
fn at(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_767_225_600_000 + ms).unwrap_or_default()
}

/// A project of this run's own, in upper case: suites share the Valkey they
/// run against, and Node's keys hold project IDs in lower case.
fn new_project() -> String {
    uuid::Uuid::new_v4().to_string().to_uppercase()
}

/// Node's snapshot `name`: the record as Node kept it, moved to `project`.
fn node_json(name: &str, project: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let node: Value = serde_json::from_str(NODE_STORE)?;
    let text = node[name]["json"]
        .to_string()
        .replace(NODE_PROJECT, project);
    Ok(serde_json::from_str(&text)?)
}

/// The TTL Node gave snapshot `name`, in seconds.
fn node_ttl(name: &str) -> Result<i64, Box<dyn std::error::Error>> {
    let node: Value = serde_json::from_str(NODE_STORE)?;
    node[name]["ttlSeconds"]
        .as_i64()
        .ok_or_else(|| format!("no TTL for {name}").into())
}

/// Node's snapshot `name` as a record of `project`.
fn node_record(name: &str, project: &str) -> Result<ApprovalRecord, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(node_json(name, project)?)?)
}

/// Node's third request as it was made, before it was rejected.
fn third_request(project: &str) -> Result<ApprovalRecord, Box<dyn std::error::Error>> {
    Ok(ApprovalRecord {
        status: ApprovalStatus::Pending,
        decided_at: None,
        decided_by_user_id: None,
        decision_reason: None,
        revision: 1,
        ..node_record("dismissed", project)?
    })
}

fn decision<'a>(
    project: &'a str,
    approval_id: &'a str,
    actor: &'a str,
    approve: bool,
) -> ApprovalDecision<'a> {
    ApprovalDecision {
        project_id: project,
        approval_id,
        actor_user_id: actor,
        approve,
        reason: None,
        plan_fingerprint: None,
    }
}

fn approval(node_id: &str) -> String {
    format!("{LOG}:{node_id}")
}

/// A Valkey of this suite's own connection, or `None` when there is none to test against.
async fn connect_valkey() -> Result<Option<ValkeyCacheBackend>, Box<dyn std::error::Error>> {
    match ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? {
        Some(url) => Ok(Some(ValkeyCacheBackend::connect(&url).await?)),
        None => Ok(None),
    }
}

fn valkey_store(valkey: &ValkeyCacheBackend) -> ApprovalStore {
    ApprovalStore::new(Arc::new(ValkeyApprovalStorage::new(valkey)))
}

/// The request kept under Node's key for `node_id`, as JSON, and its TTL in seconds.
async fn kept(
    client: &Client,
    project: &str,
    node_id: &str,
) -> Result<(Value, i64), Box<dyn std::error::Error>> {
    let key = format!(
        "workflow-approval-{}:{}",
        project.to_lowercase(),
        approval(node_id)
    );
    let raw: Option<String> = client.get(&key).await?;
    let ttl: i64 = client.ttl(&key).await?;
    Ok((serde_json::from_str(&raw.unwrap_or_default())?, ttl))
}

/// The project's list of pending requests under Node's key, and its TTL in seconds.
async fn listed(
    client: &Client,
    project: &str,
) -> Result<(Value, i64), Box<dyn std::error::Error>> {
    let key = format!("workflow-approval-index-{}", project.to_lowercase());
    let raw: Option<String> = client.get(&key).await?;
    let ttl: i64 = client.ttl(&key).await?;
    Ok((serde_json::from_str(&raw.unwrap_or_default())?, ttl))
}

/// Whether `ttl` is what Node set, less the seconds this test has run.
fn is_ttl(ttl: i64, expected: i64) -> bool {
    (expected - 10..=expected).contains(&ttl)
}

/// Removes what this test kept in the shared Valkey.
async fn forget(client: &Client, project: &str, node_ids: &[&str]) -> TestResult {
    let project = project.to_lowercase();
    let mut keys: Vec<String> = node_ids
        .iter()
        .map(|node_id| format!("workflow-approval-{project}:{}", approval(node_id)))
        .collect();
    keys.push(format!("workflow-approval-index-{project}"));
    let _: i64 = client.del(keys).await?;
    Ok(())
}

#[tokio::test]
async fn requests_are_kept_in_valkey_under_nodes_keys_for_nodes_ttls() -> TestResult {
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    // A second replica, with a connection of its own.
    let Some(replica) = connect_valkey().await? else {
        return Ok(());
    };
    let client = valkey.client().clone();
    let project = new_project();
    let (store, other) = (valkey_store(&valkey), valkey_store(&replica));
    let first_id = approval("approval-1");
    let second_id = approval("approval-2");
    let third_id = approval("approval-3");

    store.create(&node_record("created", &project)?).await?;
    let (json, ttl) = kept(&client, &project, "approval-1").await?;
    assert_eq!(json, node_json("created", &project)?);
    assert!(is_ttl(ttl, node_ttl("created")?), "{ttl}");
    let (list, ttl) = listed(&client, &project).await?;
    assert_eq!(list, json!([first_id]));
    assert!(is_ttl(ttl, 31 * 24 * 60 * 60), "{ttl}");

    let channels = [
        "slack:#ops".to_string(),
        "email:ops@example.com".to_string(),
    ];
    let noted = store
        .update_notified_channels(&project, &first_id, &channels, &[], at(0))
        .await?;
    assert_eq!(noted, Some(node_record("notified", &project)?));
    let (json, ttl) = kept(&client, &project, "approval-1").await?;
    assert_eq!(json, node_json("notified", &project)?);
    assert!(is_ttl(ttl, node_ttl("notified")?), "{ttl}");

    // Decided on the other replica, which finds the request where Node keeps it.
    let first = ApprovalDecision {
        reason: Some("  LGTM  "),
        ..decision(&project, &first_id, FIRST, true)
    };
    other.record_decision(&first, at(MINUTE)).await?;
    let (json, ttl) = kept(&client, &project, "approval-1").await?;
    assert_eq!(json, node_json("firstApproval", &project)?);
    assert!(is_ttl(ttl, node_ttl("firstApproval")?), "{ttl}");

    store
        .create(&node_record("secondCreated", &project)?)
        .await?;
    let (json, ttl) = kept(&client, &project, "approval-2").await?;
    assert_eq!(json, node_json("secondCreated", &project)?);
    assert!(is_ttl(ttl, node_ttl("secondCreated")?), "{ttl}");
    assert_eq!(
        listed(&client, &project).await?.0,
        json!([second_id, first_id])
    );

    let approved = store
        .record_decision(&decision(&project, &first_id, SECOND, true), at(2 * MINUTE))
        .await?;
    assert_eq!(approved, node_record("approved", &project)?);
    let (json, ttl) = kept(&client, &project, "approval-1").await?;
    assert_eq!(json, node_json("approved", &project)?);
    assert!(is_ttl(ttl, node_ttl("approved")?), "{ttl}");
    assert_eq!(listed(&client, &project).await?.0, json!([second_id]));
    // Decided, and still in its time: neither is timed out.
    let decided = other.mark_expired_if_pending(&project, &first_id, at(3 * MINUTE));
    assert_eq!(decided.await?, Some(node_record("approved", &project)?));
    let waiting = other.mark_expired_if_pending(&project, &second_id, at(MINUTE));
    assert_eq!(
        waiting.await?,
        Some(node_record("secondCreated", &project)?)
    );

    let expired = other
        .mark_expired_if_pending(&project, &second_id, at(MINUTE + 61_000))
        .await?;
    assert_eq!(expired, Some(node_record("expired", &project)?));
    let (json, ttl) = kept(&client, &project, "approval-2").await?;
    assert_eq!(json, node_json("expired", &project)?);
    assert!(is_ttl(ttl, node_ttl("expired")?), "{ttl}");
    assert_eq!(listed(&client, &project).await?.0, json!([]));

    store.create(&third_request(&project)?).await?;
    let rejection = ApprovalDecision {
        reason: Some("Not today"),
        ..decision(&project, &third_id, FIRST, false)
    };
    other
        .record_decision(&rejection, at(MINUTE + 66_000))
        .await?;
    let (json, ttl) = kept(&client, &project, "approval-3").await?;
    assert_eq!(json, node_json("dismissed", &project)?);
    assert!(is_ttl(ttl, node_ttl("dismissed")?), "{ttl}");

    forget(
        &client,
        &project,
        &["approval-1", "approval-2", "approval-3"],
    )
    .await
}

/// Storage that lets a rival replica decide between a read and the write
/// that follows it, or loses writes, as many as it is told to.
#[derive(Debug)]
struct Contended {
    kept: Arc<dyn ApprovalStorage>,
    rival: Mutex<Option<&'static str>>,
    lost_writes: AtomicUsize,
}

impl Contended {
    fn over(kept: Arc<dyn ApprovalStorage>) -> Arc<Self> {
        Arc::new(Self {
            kept,
            rival: Mutex::new(None),
            lost_writes: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl ApprovalStorage for Contended {
    async fn get_entry(
        &self,
        project_id: &str,
        approval_id: &str,
    ) -> Result<Option<StoredApproval>, WorkflowError> {
        self.kept.get_entry(project_id, approval_id).await
    }

    async fn put_record(&self, record: &ApprovalRecord, ttl: u64) -> Result<(), WorkflowError> {
        self.kept.put_record(record, ttl).await
    }

    async fn compare_and_swap(
        &self,
        project_id: &str,
        approval_id: &str,
        expected: &str,
        next: &ApprovalRecord,
        ttl: u64,
    ) -> Result<bool, WorkflowError> {
        let rival = self.rival.lock().take();
        if let Some(rival) = rival {
            let replica = ApprovalStore::new(Arc::clone(&self.kept));
            let decided = decision(project_id, approval_id, rival, true);
            replica.record_decision(&decided, at(MINUTE)).await?;
        }
        let lost = self
            .lost_writes
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            });
        if lost.is_ok() {
            return Ok(false);
        }
        self.kept
            .compare_and_swap(project_id, approval_id, expected, next, ttl)
            .await
    }

    async fn get_pending_ids(&self, project_id: &str) -> Result<Vec<String>, WorkflowError> {
        self.kept.get_pending_ids(project_id).await
    }

    async fn add_pending_id(
        &self,
        project_id: &str,
        id: &str,
        ttl: u64,
    ) -> Result<(), WorkflowError> {
        self.kept.add_pending_id(project_id, id, ttl).await
    }

    async fn remove_pending_ids(
        &self,
        project_id: &str,
        ids: &[String],
        ttl: u64,
    ) -> Result<(), WorkflowError> {
        self.kept.remove_pending_ids(project_id, ids, ttl).await
    }
}

/// Two people approving at once: the one whose write found the request
/// changed reads it again, and both approvals stand.
async fn both_approvals_stand(kept: Arc<dyn ApprovalStorage>, project: &str) -> TestResult {
    let storage = Contended::over(kept);
    let store = ApprovalStore::new(Arc::clone(&storage) as Arc<dyn ApprovalStorage>);
    let first_id = approval("approval-1");
    let mut request = node_record("notified", project)?;
    request.requested_by_user_id = None;
    store.create(&request).await?;

    *storage.rival.lock() = Some(FIRST);
    let approved = store
        .record_decision(&decision(project, &first_id, SECOND, true), at(2 * MINUTE))
        .await?;
    assert_eq!(approved.status, ApprovalStatus::Approved);
    assert_eq!(approved.approver_user_ids, [FIRST, SECOND]);
    assert_eq!(approved.received_approvals, 2);
    // Made and noted (2), approved by the rival (3), then by SECOND (4).
    assert_eq!(approved.revision, 4);
    assert_eq!(store.get(project, &first_id).await?, Some(approved));
    Ok(())
}

#[tokio::test]
async fn a_decision_made_between_a_read_and_a_write_is_kept() -> TestResult {
    both_approvals_stand(Arc::new(InMemoryApprovalStorage::default()), &new_project()).await?;
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let project = new_project();
    both_approvals_stand(Arc::new(ValkeyApprovalStorage::new(&valkey)), &project).await?;
    forget(valkey.client(), &project, &["approval-1"]).await
}

#[tokio::test]
async fn a_request_that_keeps_changing_is_given_up_on_as_node_gives_up() -> TestResult {
    let storage = Contended::over(Arc::new(InMemoryApprovalStorage::default()));
    let store = ApprovalStore::new(Arc::clone(&storage) as Arc<dyn ApprovalStorage>);
    let project = new_project();
    let first_id = approval("approval-1");
    let created = node_record("created", &project)?;
    store.create(&created).await?;

    // Five writes lost in a row: Node's attempts, and its words.
    storage.lost_writes.store(5, Ordering::SeqCst);
    let given_up = store
        .record_decision(&decision(&project, &first_id, FIRST, true), at(MINUTE))
        .await;
    assert_eq!(
        given_up,
        Err(WorkflowError::BadData(
            "Could not record workflow approval decision due to concurrent updates. Please try again."
                .to_string()
        ))
    );
    // The request as it is then, unchanged.
    storage.lost_writes.store(5, Ordering::SeqCst);
    let channels = ["slack:#ops".to_string()];
    let noted = store
        .update_notified_channels(&project, &first_id, &channels, &[], at(0))
        .await?;
    assert_eq!(noted, Some(created.clone()));
    storage.lost_writes.store(5, Ordering::SeqCst);
    let expired = store
        .mark_expired_if_pending(&project, &first_id, at(91 * MINUTE))
        .await?;
    assert_eq!(expired, Some(created.clone()));

    // Four lost writes, then one that lands.
    storage.lost_writes.store(4, Ordering::SeqCst);
    let approved = store
        .record_decision(&decision(&project, &first_id, FIRST, true), at(MINUTE))
        .await?;
    assert_eq!(approved.status, ApprovalStatus::AwaitingSecondApproval);
    Ok(())
}

#[tokio::test]
async fn a_request_no_longer_kept_is_not_changed() -> TestResult {
    let store = ApprovalStore::default();
    let project = new_project();
    let id = approval("approval-1");
    let channels = ["slack:#ops".to_string()];
    assert_eq!(
        store
            .update_notified_channels(&project, &id, &channels, &[], at(0))
            .await?,
        None
    );
    assert_eq!(
        store.mark_expired_if_pending(&project, &id, at(0)).await?,
        None
    );
    Ok(())
}

/// Storage holding one request, under whatever key it is asked for.
#[derive(Debug)]
struct Misfiled(StoredApproval);

#[async_trait]
impl ApprovalStorage for Misfiled {
    async fn get_entry(&self, _: &str, _: &str) -> Result<Option<StoredApproval>, WorkflowError> {
        Ok(Some(self.0.clone()))
    }

    async fn put_record(&self, _: &ApprovalRecord, _: u64) -> Result<(), WorkflowError> {
        Ok(())
    }

    async fn compare_and_swap(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &ApprovalRecord,
        _: u64,
    ) -> Result<bool, WorkflowError> {
        Ok(true)
    }

    async fn get_pending_ids(&self, _: &str) -> Result<Vec<String>, WorkflowError> {
        Ok(Vec::new())
    }

    async fn add_pending_id(&self, _: &str, _: &str, _: u64) -> Result<(), WorkflowError> {
        Ok(())
    }

    async fn remove_pending_ids(&self, _: &str, _: &[String], _: u64) -> Result<(), WorkflowError> {
        Ok(())
    }
}

#[tokio::test]
async fn a_request_naming_another_project_is_not_that_projects() -> TestResult {
    let theirs = node_record("created", &new_project())?;
    let raw_json = serde_json::to_string(&theirs)?;
    let store = ApprovalStore::new(Arc::new(Misfiled(StoredApproval {
        record: theirs.clone(),
        raw_json,
    })));
    let mine = new_project();
    let id = theirs.approval_id.clone();
    assert_eq!(
        store.get(&theirs.project_id, &id).await?,
        Some(theirs.clone())
    );
    assert_eq!(store.get(&mine, &id).await?, None);
    assert_eq!(
        store
            .record_decision(&decision(&mine, &id, FIRST, true), at(MINUTE))
            .await,
        Err(WorkflowError::NotFound(
            "Workflow approval request not found in this project.".to_string()
        ))
    );
    let channels = ["slack:#ops".to_string()];
    let noted = store.update_notified_channels(&mine, &id, &channels, &[], at(0));
    assert_eq!(noted.await?, None);
    let expired = store.mark_expired_if_pending(&mine, &id, at(91 * MINUTE));
    assert_eq!(expired.await?, None);
    Ok(())
}

#[tokio::test]
async fn a_projects_pending_list_is_newest_first_without_repeats_up_to_500() -> TestResult {
    let storage = Arc::new(InMemoryApprovalStorage::default());
    let store = ApprovalStore::new(Arc::clone(&storage) as Arc<dyn ApprovalStorage>);
    let project = new_project();
    let request = node_record("created", &project)?;
    for n in 0..501 {
        let approval_id = format!("{LOG}:step-{n}");
        store
            .create(&ApprovalRecord {
                approval_id,
                ..request.clone()
            })
            .await?;
    }
    let pending = storage.get_pending_ids(&project).await?;
    assert_eq!(pending.len(), 500);
    assert_eq!(
        pending.first().map(String::as_str),
        Some(&*format!("{LOG}:step-500"))
    );
    assert_eq!(
        pending.last().map(String::as_str),
        Some(&*format!("{LOG}:step-1"))
    );

    // Made again, a request moves to the front, listed once.
    let again = format!("{LOG}:step-250");
    store
        .create(&ApprovalRecord {
            approval_id: again.clone(),
            ..request.clone()
        })
        .await?;
    let pending = storage.get_pending_ids(&project).await?;
    assert_eq!(pending.len(), 500);
    assert_eq!(pending.first(), Some(&again));
    assert_eq!(pending.iter().filter(|id| **id == again).count(), 1);
    Ok(())
}

#[tokio::test]
async fn the_inbox_lists_what_can_still_be_decided_and_drops_the_rest_from_the_list() -> TestResult
{
    let storage = Arc::new(InMemoryApprovalStorage::default());
    let store = ApprovalStore::new(Arc::clone(&storage) as Arc<dyn ApprovalStorage>);
    let project = new_project();
    let request = node_record("created", &project)?;
    for node_id in ["step-a", "step-b", "step-c"] {
        store
            .create(&ApprovalRecord {
                approval_id: approval(node_id),
                node_id: node_id.to_string(),
                ..request.clone()
            })
            .await?;
    }
    // Decided since it was listed: kept, but no longer waiting on anyone.
    storage
        .put_record(
            &ApprovalRecord {
                approval_id: approval("step-b"),
                node_id: "step-b".to_string(),
                status: ApprovalStatus::Dismissed,
                ..request.clone()
            },
            600,
        )
        .await?;

    let listed: Vec<String> = store
        .list_pending(&project, at(MINUTE), 10)
        .await?
        .into_iter()
        .map(|record| record.node_id)
        .collect();
    assert_eq!(listed, vec!["step-c".to_string(), "step-a".to_string()]);
    assert_eq!(
        storage.get_pending_ids(&project).await?,
        vec![approval("step-c"), approval("step-a")]
    );
    let first = store.list_pending(&project, at(MINUTE), 1).await?;
    assert_eq!(first.len(), 1);
    assert_eq!(
        store.list_pending(&new_project(), at(MINUTE), 10).await?,
        Vec::new()
    );

    // Expired at 01:30: nothing is listed, and the list is emptied.
    assert_eq!(
        store.list_pending(&project, at(91 * MINUTE), 10).await?,
        Vec::new()
    );
    assert_eq!(
        storage.get_pending_ids(&project).await?,
        Vec::<String>::new()
    );
    Ok(())
}

/// Storage whose lists of pending requests cannot be reached once `broken`.
#[derive(Debug, Default)]
struct Unlistable {
    kept: InMemoryApprovalStorage,
    broken: AtomicBool,
}

impl Unlistable {
    fn reach(&self) -> Result<(), WorkflowError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(WorkflowError::Internal(CACHE_NOT_CONNECTED.to_string()));
        }
        Ok(())
    }
}

#[async_trait]
impl ApprovalStorage for Unlistable {
    async fn get_entry(
        &self,
        project_id: &str,
        approval_id: &str,
    ) -> Result<Option<StoredApproval>, WorkflowError> {
        self.kept.get_entry(project_id, approval_id).await
    }

    async fn put_record(&self, record: &ApprovalRecord, ttl: u64) -> Result<(), WorkflowError> {
        self.kept.put_record(record, ttl).await
    }

    async fn compare_and_swap(
        &self,
        project_id: &str,
        approval_id: &str,
        expected: &str,
        next: &ApprovalRecord,
        ttl: u64,
    ) -> Result<bool, WorkflowError> {
        self.kept
            .compare_and_swap(project_id, approval_id, expected, next, ttl)
            .await
    }

    async fn get_pending_ids(&self, project_id: &str) -> Result<Vec<String>, WorkflowError> {
        self.reach()?;
        self.kept.get_pending_ids(project_id).await
    }

    async fn add_pending_id(
        &self,
        project_id: &str,
        id: &str,
        ttl: u64,
    ) -> Result<(), WorkflowError> {
        self.reach()?;
        self.kept.add_pending_id(project_id, id, ttl).await
    }

    async fn remove_pending_ids(
        &self,
        project_id: &str,
        ids: &[String],
        ttl: u64,
    ) -> Result<(), WorkflowError> {
        self.reach()?;
        self.kept.remove_pending_ids(project_id, ids, ttl).await
    }
}

#[tokio::test]
async fn a_pending_list_that_cannot_be_changed_does_not_undo_a_decision() -> TestResult {
    let storage = Arc::new(Unlistable::default());
    let store = ApprovalStore::new(Arc::clone(&storage) as Arc<dyn ApprovalStorage>);
    let project = new_project();
    let mut request = node_record("created", &project)?;
    request.required_approvals = 1;
    store.create(&request).await?;
    let first_id = request.approval_id.clone();

    // Out of reach: that is logged, and the decision stands.
    storage.broken.store(true, Ordering::SeqCst);
    let approved = store
        .record_decision(&decision(&project, &first_id, FIRST, true), at(MINUTE))
        .await?;
    assert_eq!(approved.status, ApprovalStatus::Approved);
    storage.broken.store(false, Ordering::SeqCst);
    assert_eq!(
        storage.get_pending_ids(&project).await?,
        std::slice::from_ref(&first_id)
    );

    // Already off the list: the list is left as it is.
    let second = ApprovalRecord {
        approval_id: approval("approval-2"),
        ..request.clone()
    };
    store.create(&second).await?;
    let both = [first_id, second.approval_id.clone()];
    storage.remove_pending_ids(&project, &both, 60).await?;
    let rejected = store
        .record_decision(
            &decision(&project, &second.approval_id, FIRST, false),
            at(MINUTE),
        )
        .await?;
    assert_eq!(rejected.status, ApprovalStatus::Dismissed);
    assert!(storage.get_pending_ids(&project).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_pending_list_that_is_not_a_list_is_refused_as_node_refuses_it() -> TestResult {
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let client = valkey.client().clone();
    let project = new_project();
    let store = valkey_store(&valkey);
    let index = format!("workflow-approval-index-{}", project.to_lowercase());

    // An empty one is no list at all.
    let _: () = client.set(&index, "", None, None, false).await?;
    store.create(&node_record("created", &project)?).await?;
    assert_eq!(
        listed(&client, &project).await?.0,
        json!([approval("approval-1")])
    );

    let _: () = client.set(&index, "{\"a\":1}", None, None, false).await?;
    let refused = store.create(&node_record("secondCreated", &project)?).await;
    assert_eq!(refused, Err(WorkflowError::BadData(NOT_A_LIST.to_string())));
    forget(&client, &project, &["approval-1", "approval-2"]).await
}

// A command Valkey fails - here, reading a request's key that holds a list -
// is answered as Node's cache answers one it cannot send.
#[tokio::test]
async fn a_command_valkey_fails_is_reported_as_nodes_cache_reports_it() -> TestResult {
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let client = valkey.client().clone();
    let project = new_project();
    let storage = ValkeyApprovalStorage::new(&valkey);
    assert!(format!("{storage:?}").starts_with("ValkeyApprovalStorage { id: "));
    let request = node_record("created", &project)?;
    let key = format!(
        "workflow-approval-{}:{}",
        project.to_lowercase(),
        request.approval_id
    );
    let rpush = CustomCommand::new_static("RPUSH", ClusterHash::FirstKey, false);
    let _: i64 = client
        .custom(rpush, vec![key.clone(), "not a request".to_string()])
        .await?;

    let read = storage.get_entry(&project, &request.approval_id).await;
    assert_eq!(
        read,
        Err(WorkflowError::Internal(CACHE_NOT_CONNECTED.to_string()))
    );
    let swap = storage.compare_and_swap(&project, &request.approval_id, "{}", &request, 60);
    assert_eq!(
        swap.await,
        Err(WorkflowError::Internal(CANNOT_SAVE.to_string()))
    );
    let _: i64 = client.del(key).await?;
    Ok(())
}

#[tokio::test]
async fn a_valkey_that_cannot_be_reached_is_reported_as_nodes_cache_reports_it() -> TestResult {
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let storage = Arc::new(ValkeyApprovalStorage::new(&valkey));
    let store = ApprovalStore::new(Arc::clone(&storage) as Arc<dyn ApprovalStorage>);
    let project = new_project();
    let request = node_record("created", &project)?;
    let raw_json = serde_json::to_string(&request)?;
    let _: () = valkey.client().quit().await?;

    let not_connected = Err(WorkflowError::Internal(CACHE_NOT_CONNECTED.to_string()));
    let bounded = std::time::Duration::from_secs(30);
    let read = tokio::time::timeout(bounded, store.get(&project, &request.approval_id)).await?;
    assert_eq!(read, not_connected);
    let made = tokio::time::timeout(bounded, store.create(&request)).await?;
    assert_eq!(made, not_connected.map(|_| ()));
    let listed = tokio::time::timeout(bounded, storage.get_pending_ids(&project)).await?;
    assert_eq!(
        listed,
        Err(WorkflowError::Internal(CACHE_NOT_CONNECTED.to_string()))
    );
    let swap = storage.compare_and_swap(&project, &request.approval_id, &raw_json, &request, 60);
    assert_eq!(
        tokio::time::timeout(bounded, swap).await?,
        Err(WorkflowError::Internal(CANNOT_SAVE.to_string()))
    );
    Ok(())
}
