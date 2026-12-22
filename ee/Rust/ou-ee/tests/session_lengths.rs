//! The Enterprise Edition's session lengths, held to what Node's answer
//! (`fixtures/node_session_lengths.json`):
//!
//! - `store`: what `SessionLengthStore.readLengths` read from each state of the zero
//!   `GlobalConfig` row the lengths are kept in;
//! - `provider`: `SessionLengthProvider` driven step by step - its reads held until released,
//!   its clock moved by hand - and, at every settle, what each ask and refresh had answered and
//!   how many reads it had made.

use async_trait::async_trait;
use ou_auth::session_length::{SessionLengthRule, SessionLengthSource, SessionLengths};
use ou_auth::AuthError;
use ou_base_api::AuthClock;
use ou_ee::session_length::{
    PgSessionLengthStore, SessionLengthArea, SessionLengthProvider, SessionLengthsLoader,
    SESSION_LENGTHS_CACHE_TTL_MS, SESSION_LENGTHS_RETRY_AFTER_FAILURE_MS,
    SESSION_LENGTHS_UNREAD_MESSAGE,
};
use ou_ee::EnterpriseAreaHook;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use std::collections::VecDeque;
use std::error::Error;
use std::future::Future;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

type TestResult = Result<(), Box<dyn Error>>;

/// As long as anything here may take.
const BOUND: Duration = Duration::from_secs(20);

/// `work`, which waits on the provider's reads, given [`BOUND`] to finish in.
async fn bounded<T>(work: impl Future<Output = T>) -> Result<T, Box<dyn Error>> {
    Ok(tokio::time::timeout(BOUND, work).await?)
}

fn node() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(include_str!(
        "fixtures/node_session_lengths.json"
    ))?)
}

fn rule_json(rule: SessionLengthRule) -> Value {
    json!({
        "lengthInMinutes": rule.length_in_minutes,
        "idleTimeoutInMinutes": rule.idle_timeout_in_minutes,
    })
}

/// Lengths as Node writes them.
fn lengths_json(lengths: SessionLengths) -> Value {
    json!({ "standard": rule_json(lengths.standard), "sso": rule_json(lengths.sso) })
}

fn rule_of(value: &Value) -> SessionLengthRule {
    SessionLengthRule {
        length_in_minutes: value["lengthInMinutes"].as_i64(),
        idle_timeout_in_minutes: value["idleTimeoutInMinutes"].as_i64(),
    }
}

fn lengths_of(value: &Value) -> SessionLengths {
    SessionLengths {
        standard: rule_of(&value["standard"]),
        sso: rule_of(&value["sso"]),
    }
}

/// A clock moved by hand.
#[derive(Debug)]
struct Clock(AtomicI64);

impl AuthClock for Clock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Reads that wait until they are released, in the order they were made.
#[derive(Debug, Default)]
struct HeldReads {
    made: AtomicUsize,
    waiting: Mutex<VecDeque<oneshot::Sender<Result<SessionLengths, String>>>>,
}

#[async_trait]
impl SessionLengthsLoader for HeldReads {
    async fn load_lengths(&self) -> Result<SessionLengths, String> {
        let (answer, answered) = oneshot::channel();
        self.waiting.lock().push_back(answer);
        self.made.fetch_add(1, Ordering::SeqCst);
        answered
            .await
            .unwrap_or_else(|_| Err("never answered".to_string()))
    }
}

/// Everything that can run, run: reads, asks and the provider's own work wake one another
/// across a few turns of the runtime.
async fn settle() {
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
}

/// What an ask or a refresh answered, as the fixture writes it.
fn answered(outcome: Result<Value, AuthError>) -> Value {
    match outcome {
        Ok(value) => value,
        Err(error) => json!({ "error": error.to_string() }),
    }
}

/// An ask or a refresh on its way, by its id: taken once it has answered.
type Asked = (String, Option<JoinHandle<Result<Value, AuthError>>>);

/// Runs one of Node's scenarios, and gives what was written at each settle.
async fn run(steps: &[Value], lengths: &Value, start: i64) -> Result<Vec<Value>, Box<dyn Error>> {
    let reads = Arc::new(HeldReads::default());
    let clock = Arc::new(Clock(AtomicI64::new(start)));
    let provider = SessionLengthProvider::with_clock(reads.clone(), clock.clone());
    let mut asks: Vec<Asked> = Vec::new();
    let mut answers = Map::new();
    let mut settles = Vec::new();
    for step in steps {
        let id = step["id"].as_str().unwrap_or_default().to_string();
        match step["do"].as_str().ok_or("a step does nothing")? {
            "at" => clock
                .0
                .store(step["ms"].as_i64().ok_or("no time")?, Ordering::SeqCst),
            "ask" => {
                let provider = provider.clone();
                let ask = tokio::spawn(async move {
                    let read = provider.lengths().await?;
                    Ok(json!({ "lengths": lengths_json(read) }))
                });
                answers.insert(id.clone(), json!("pending"));
                asks.push((id, Some(ask)));
            }
            "refresh" => {
                let provider = provider.clone();
                let refresh = tokio::spawn(async move {
                    let read = provider.refresh().await;
                    Ok(json!({ "refreshed": read.map(lengths_json) }))
                });
                answers.insert(id.clone(), json!("pending"));
                asks.push((id, Some(refresh)));
            }
            "forget" => provider.forget(),
            action @ ("release" | "fail") => {
                let answer = {
                    let mut waiting = reads.waiting.lock();
                    if step["newest"].as_bool() == Some(true) {
                        waiting.pop_back()
                    } else {
                        waiting.pop_front()
                    }
                }
                .ok_or("no read to answer")?;
                let read = if action == "release" {
                    let name = step["with"].as_str().ok_or("no lengths named")?;
                    Ok(lengths_of(&lengths[name]))
                } else {
                    Err(step["because"].as_str().unwrap_or_default().to_string())
                };
                answer.send(read).map_err(|_| "the read was not waiting")?;
            }
            "settle" => {
                settle().await;
                for (id, ask) in &mut asks {
                    if ask.as_ref().is_some_and(JoinHandle::is_finished) {
                        if let Some(done) = ask.take() {
                            let outcome = tokio::time::timeout(BOUND, done).await??;
                            answers.insert(id.clone(), answered(outcome));
                        }
                    }
                }
                settles.push(json!({
                    "reads": reads.made.load(Ordering::SeqCst),
                    "readsOnTheirWay": reads.waiting.lock().len(),
                    "answers": Value::Object(answers.clone()),
                }));
            }
            other => return Err(format!("no step {other}").into()),
        }
    }
    // Nothing is left waiting on a read the scenario never answered.
    reads.waiting.lock().clear();
    for (_, ask) in asks {
        if let Some(ask) = ask {
            ask.abort();
        }
    }
    Ok(settles)
}

#[tokio::test]
async fn the_lengths_are_held_as_node_holds_them() -> TestResult {
    let node = node()?;
    assert_eq!(node["cacheTtlInMs"], json!(SESSION_LENGTHS_CACHE_TTL_MS));
    assert_eq!(
        node["retryAfterFailureInMs"],
        json!(SESSION_LENGTHS_RETRY_AFTER_FAILURE_MS)
    );
    let start = node["start"].as_i64().ok_or("no start")?;
    let scenarios = node["provider"].as_array().ok_or("no scenarios")?;
    assert_eq!(scenarios.len(), 12);
    for scenario in scenarios {
        let steps = scenario["steps"].as_array().ok_or("no steps")?;
        let settles = run(steps, &node["lengths"], start).await?;
        assert_eq!(
            Value::Array(settles),
            scenario["settles"],
            "{}",
            scenario["name"]
        );
    }
    Ok(())
}

#[tokio::test]
async fn nothing_read_is_refused_with_nodes_reason() -> TestResult {
    let node = node()?;
    let refused = node["provider"]
        .as_array()
        .ok_or("no scenarios")?
        .iter()
        .flat_map(|scenario| scenario["settles"].as_array().cloned().unwrap_or_default())
        .find_map(|settle| {
            settle["answers"]["a1"]["error"]
                .as_str()
                .map(str::to_string)
        })
        .ok_or("no ask was refused")?;
    assert_eq!(refused, SESSION_LENGTHS_UNREAD_MESSAGE);
    Ok(())
}

/// Lengths that are always these.
#[derive(Debug)]
struct Kept(Result<SessionLengths, String>, AtomicUsize);

#[async_trait]
impl SessionLengthsLoader for Kept {
    async fn load_lengths(&self) -> Result<SessionLengths, String> {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0.clone()
    }
}

#[tokio::test]
async fn core_is_told_the_lengths_set_and_none_without_them() -> TestResult {
    let eight_hours = SessionLengths {
        standard: SessionLengthRule {
            length_in_minutes: Some(480),
            idle_timeout_in_minutes: None,
        },
        sso: SessionLengthRule::default(),
    };
    let set = SessionLengthProvider::new(Arc::new(Kept(Ok(eight_hours), AtomicUsize::new(0))));
    assert_eq!(
        bounded(set.user_session_lengths()).await??,
        Some(eight_hours)
    );
    let none = SessionLengthProvider::new(Arc::new(Kept(
        Ok(SessionLengths::default()),
        AtomicUsize::new(0),
    )));
    assert_eq!(bounded(none.user_session_lengths()).await??, None);
    // A change is forgotten through core's trait as through `forget`.
    let reads = Arc::new(Kept(Ok(eight_hours), AtomicUsize::new(0)));
    let source: Arc<dyn SessionLengthSource> = Arc::new(SessionLengthProvider::new(reads.clone()));
    bounded(source.user_session_lengths()).await??;
    bounded(source.user_session_lengths()).await??;
    assert_eq!(reads.1.load(Ordering::SeqCst), 1);
    source.forget_user_session_lengths();
    bounded(source.user_session_lengths()).await??;
    assert_eq!(reads.1.load(Ordering::SeqCst), 2);
    // Never read: the session cannot be checked.
    let unread = SessionLengthProvider::new(Arc::new(Kept(
        Err("the database did not answer".to_string()),
        AtomicUsize::new(0),
    )));
    let refused = bounded(unread.user_session_lengths()).await?;
    assert!(
        matches!(&refused, Err(AuthError::Internal(why)) if why == SESSION_LENGTHS_UNREAD_MESSAGE),
        "{refused:?}"
    );
    assert_eq!(format!("{unread:?}"), "SessionLengthProvider { .. }");
    Ok(())
}

#[tokio::test]
async fn the_area_reads_the_lengths_at_boot_and_never_fails() -> TestResult {
    let reads = Arc::new(Kept(
        Err("the database did not answer".to_string()),
        AtomicUsize::new(0),
    ));
    let area = SessionLengthArea::new(SessionLengthProvider::new(reads.clone()));
    assert_eq!(area.name(), "SessionLength");
    assert_eq!(bounded(area.init()).await?, Ok(()));
    assert_eq!(reads.1.load(Ordering::SeqCst), 1);
    Ok(())
}

/// The first read never lands; every one after it reads eight hours.
#[derive(Debug, Default)]
struct FirstNeverLands(AtomicUsize);

#[async_trait]
impl SessionLengthsLoader for FirstNeverLands {
    async fn load_lengths(&self) -> Result<SessionLengths, String> {
        if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            std::future::pending::<()>().await;
        }
        Ok(SessionLengths {
            standard: SessionLengthRule {
                length_in_minutes: Some(480),
                idle_timeout_in_minutes: None,
            },
            sso: SessionLengthRule::default(),
        })
    }
}

#[test]
fn a_read_that_stopped_before_it_landed_is_read_again() -> TestResult {
    let reads = Arc::new(FirstNeverLands::default());
    let provider = SessionLengthProvider::new(reads.clone());
    // A read on its way when its runtime shut down: it stops there, and never lands.
    let first = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    first.block_on(async {
        let asking = provider.clone();
        tokio::spawn(async move { asking.lengths().await });
        settle().await;
    });
    drop(first);
    assert_eq!(reads.0.load(Ordering::SeqCst), 1);
    // The next ask is not left waiting on it: it reads again.
    let second = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let answered = second.block_on(bounded(provider.lengths()))??;
    assert_eq!(answered.standard.length_in_minutes, Some(480));
    assert_eq!(reads.0.load(Ordering::SeqCst), 2);
    Ok(())
}

#[test]
fn an_ask_waiting_on_a_read_that_stopped_is_answered_as_when_the_read_fails() -> TestResult {
    let reads = Arc::new(FirstNeverLands::default());
    let provider = SessionLengthProvider::new(reads.clone());
    // A read on its way on one runtime...
    let first = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    first.block_on(async {
        let asking = provider.clone();
        tokio::spawn(async move { asking.lengths().await });
        settle().await;
    });
    // ...that an ask on another runtime waits on, instead of reading again.
    let second = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let asking = provider.clone();
    let waiting = second.spawn(async move { asking.lengths().await });
    second.block_on(settle());
    assert_eq!(reads.0.load(Ordering::SeqCst), 1);
    // The read's runtime shuts down before it lands: the ask is answered as when the read
    // fails with nothing read before.
    drop(first);
    let refused = second.block_on(bounded(waiting))??;
    assert!(
        matches!(&refused, Err(AuthError::Internal(why)) if why == SESSION_LENGTHS_UNREAD_MESSAGE),
        "{refused:?}"
    );
    assert_eq!(reads.0.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn the_lengths_are_read_where_node_keeps_them() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = PgSessionLengthStore::new(pool.clone());
    assert_eq!(format!("{store:?}"), "PgSessionLengthStore { .. }");
    let node = node()?;
    let cases = node["store"].as_array().ok_or("no store cases")?;
    assert_eq!(cases.len(), 11);
    for case in cases {
        let set = &case["set"];
        // What the case sets, over the row as a new installation has it: no lengths, and SSO
        // sign-ins held to every sign-in's rule.
        let length = |column: &str| set[column].as_i64().map(i32::try_from).transpose();
        let separate = match set.get("useSeparateSsoSessionLengths") {
            Some(value) => value.as_bool(),
            None => Some(false),
        };
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "sessionLengthInMinutes" = $1, "sessionIdleTimeoutInMinutes" = $2, "useSeparateSsoSessionLengths" = $3, "ssoSessionLengthInMinutes" = $4, "ssoSessionIdleTimeoutInMinutes" = $5, "deletedAt" = CASE WHEN $6 THEN now() END WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .bind(length("sessionLengthInMinutes")?)
        .bind(length("sessionIdleTimeoutInMinutes")?)
        .bind(separate)
        .bind(length("ssoSessionLengthInMinutes")?)
        .bind(length("ssoSessionIdleTimeoutInMinutes")?)
        .bind(case["softDeleted"].as_bool() == Some(true))
        .execute(&pool)
        .await?;
        if case["absent"].as_bool() == Some(true) {
            sqlx::query(
                r#"DELETE FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
            )
            .execute(&pool)
            .await?;
        }
        let read = bounded(store.load_lengths()).await??;
        assert_eq!(lengths_json(read), case["lengths"], "{}", case["name"]);
    }

    // A database that cannot be asked is a read that failed.
    let closed = PgPoolOptions::new().connect_lazy_with((*pool.connect_options()).clone());
    closed.close().await;
    let failed = bounded(PgSessionLengthStore::new(closed).load_lengths()).await?;
    assert!(failed.is_err(), "{failed:?}");
    Ok(())
}
