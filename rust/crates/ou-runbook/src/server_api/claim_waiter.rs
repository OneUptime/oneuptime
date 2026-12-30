//! Shared event-driven long-poll waiter for Runner, Kubernetes AI agent, and Resource AI agent
//! `claim-next-job` requests.
//!
//! Replaces the 100 ms PostgreSQL busy-poll loop with:
//! 1. A Valkey Pub/Sub subscriber on `runner-job:pending` (published by
//!    `ou-model-hooks::runner::notify_runner_job_pending`),
//! 2. A PostgreSQL `LISTEN` subscriber on `ou_runner_job_pending` (for installs without Valkey
//!    and direct SQL `RunnerJob` inserts across replicas),
//! 3. Local broadcast wake-ups for in-process job enqueues, and
//! 4. A bounded fallback safety poll.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ou_cache::PubSubBackend;
use ou_model_hooks::runner::RUNNER_JOB_PENDING_CHANNEL;
use parking_lot::Mutex;
use sqlx::postgres::PgListener;
use sqlx::PgPool;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// PostgreSQL `LISTEN`/`NOTIFY` channel for newly pending `RunnerJob` wake scopes.
pub(crate) const PG_RUNNER_JOB_PENDING_CHANNEL: &str = "ou_runner_job_pending";
/// Fallback safety poll interval when Valkey Pub/Sub or PostgreSQL LISTEN is connected.
pub(super) const CLAIM_PUBSUB_FALLBACK_INTERVAL: Duration = Duration::from_secs(5);
/// Fallback safety poll interval when neither Pub/Sub nor PostgreSQL LISTEN is connected yet.
pub(super) const CLAIM_FALLBACK_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Initial reconnect backoff when a subscription stream ends.
const PUBSUB_RECONNECT_BASE: Duration = Duration::from_millis(500);
/// Maximum reconnect backoff for subscriber loops.
const PUBSUB_RECONNECT_MAX: Duration = Duration::from_secs(5);

/// Coordinates `claim-next-job` long-poll wake-ups across Runners and dedicated AI agents.
pub(super) struct RunnerJobWaiter {
    tx: broadcast::Sender<String>,
    pubsub_connected: Arc<AtomicBool>,
    pubsub_started: AtomicBool,
    pg_connected: Arc<AtomicBool>,
    pg_started: AtomicBool,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Drop for RunnerJobWaiter {
    fn drop(&mut self) {
        for handle in self.tasks.get_mut().drain(..) {
            handle.abort();
        }
    }
}

impl std::fmt::Debug for RunnerJobWaiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunnerJobWaiter")
            .field(
                "pubsub_connected",
                &self.pubsub_connected.load(Ordering::Acquire),
            )
            .field("pg_connected", &self.pg_connected.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl RunnerJobWaiter {
    /// Builds a waiter backed by the engine's pending-job broadcast sender.
    pub(super) fn new(tx: broadcast::Sender<String>) -> Self {
        Self {
            tx,
            pubsub_connected: Arc::new(AtomicBool::new(false)),
            pubsub_started: AtomicBool::new(false),
            pg_connected: Arc::new(AtomicBool::new(false)),
            pg_started: AtomicBool::new(false),
            tasks: Mutex::new(Vec::new()),
        }
    }

    fn is_listener_connected(&self) -> bool {
        self.pubsub_connected.load(Ordering::Acquire) || self.pg_connected.load(Ordering::Acquire)
    }

    /// Spawns at most one background subscriber listening on `runner-job:pending` and relaying
    /// wake scopes to local long-pollers.
    pub(super) fn attach_pubsub(&self, pubsub: Arc<dyn PubSubBackend>) {
        if self.pubsub_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let tx = self.tx.clone();
        let connected = Arc::clone(&self.pubsub_connected);
        let handle = tokio::spawn(async move {
            let mut backoff = PUBSUB_RECONNECT_BASE;
            loop {
                match pubsub.subscribe(RUNNER_JOB_PENDING_CHANNEL).await {
                    Ok(mut rx) => {
                        connected.store(true, Ordering::Release);
                        backoff = PUBSUB_RECONNECT_BASE;
                        while let Some(scope) = rx.recv().await {
                            let trimmed = scope.trim();
                            if !trimmed.is_empty() {
                                let _ = tx.send(trimmed.to_string());
                            }
                        }
                        connected.store(false, Ordering::Release);
                        tracing::debug!(
                            channel = RUNNER_JOB_PENDING_CHANNEL,
                            "runner-job pending Pub/Sub stream ended; reconnecting"
                        );
                    }
                    Err(err) => {
                        connected.store(false, Ordering::Release);
                        tracing::debug!(
                            channel = RUNNER_JOB_PENDING_CHANNEL,
                            error = %err,
                            "failed to subscribe to runner-job pending Pub/Sub; falling back to periodic polling"
                        );
                    }
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(PUBSUB_RECONNECT_MAX);
            }
        });
        self.tasks.lock().push(handle);
    }

    /// Spawns at most one PostgreSQL `LISTEN ou_runner_job_pending` task relaying wake scopes
    /// for direct SQL `RunnerJob` inserts and deployments running without Valkey.
    pub(super) fn attach_pg_listener(&self, pool: PgPool) {
        if self.pg_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let tx = self.tx.clone();
        let connected = Arc::clone(&self.pg_connected);
        let handle = tokio::spawn(async move {
            let mut backoff = PUBSUB_RECONNECT_BASE;
            loop {
                let listened = async {
                    let mut listener = PgListener::connect_with(&pool).await?;
                    listener.listen(PG_RUNNER_JOB_PENDING_CHANNEL).await?;
                    Ok::<_, sqlx::Error>(listener)
                }
                .await;
                match listened {
                    Ok(mut listener) => {
                        connected.store(true, Ordering::Release);
                        backoff = PUBSUB_RECONNECT_BASE;
                        loop {
                            match listener.recv().await {
                                Ok(notification) => {
                                    let trimmed = notification.payload().trim();
                                    if !trimmed.is_empty() {
                                        let _ = tx.send(trimmed.to_string());
                                    }
                                }
                                Err(err) => {
                                    tracing::debug!(
                                        channel = PG_RUNNER_JOB_PENDING_CHANNEL,
                                        error = %err,
                                        "runner-job pending PG LISTEN ended; reconnecting"
                                    );
                                    break;
                                }
                            }
                        }
                        connected.store(false, Ordering::Release);
                    }
                    Err(err) => {
                        connected.store(false, Ordering::Release);
                        tracing::debug!(
                            channel = PG_RUNNER_JOB_PENDING_CHANNEL,
                            error = %err,
                            "failed to attach PG LISTEN for runner jobs; retrying"
                        );
                    }
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(PUBSUB_RECONNECT_MAX);
            }
        });
        self.tasks.lock().push(handle);
    }

    /// Shared long-poll loop for Runner, Kubernetes AI agent, and Resource AI agent claims.
    ///
    /// Subscribes to wake-ups *before* running the first claim so a job enqueued between an empty
    /// claim and the wait is never missed.
    pub(super) async fn claim_with_long_poll<T, E, F, Fut>(
        &self,
        scopes: &[String],
        wait_seconds: u64,
        mut try_claim: F,
    ) -> Result<Option<T>, E>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<Option<T>, E>>,
    {
        let waited = wait_seconds > 0;
        let deadline = Instant::now() + Duration::from_secs(wait_seconds);
        let mut rx = waited.then(|| self.tx.subscribe());

        loop {
            if let Some(claimed) = try_claim().await? {
                return Ok(Some(claimed));
            }
            let now = Instant::now();
            if !waited || now >= deadline {
                return Ok(None);
            }
            let interval = if self.is_listener_connected() {
                CLAIM_PUBSUB_FALLBACK_INTERVAL
            } else {
                CLAIM_FALLBACK_POLL_INTERVAL
            };
            let slice_deadline = (now + interval).min(deadline);
            let Some(ref mut receiver) = rx else {
                return Ok(None);
            };
            wait_for_matching_scope(receiver, scopes, slice_deadline).await;
        }
    }
}

async fn wait_for_matching_scope(
    rx: &mut broadcast::Receiver<String>,
    scopes: &[String],
    slice_deadline: Instant,
) {
    loop {
        let now = Instant::now();
        if now >= slice_deadline {
            return;
        }
        let remaining = slice_deadline.saturating_duration_since(now);
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(scope)) => {
                if scope == "*" || scopes.iter().any(|wanted| wanted == &scope) {
                    return;
                }
            }
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => return,
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                tokio::time::sleep(slice_deadline.saturating_duration_since(Instant::now())).await;
                return;
            }
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn idle_wait_makes_bounded_queries_and_pubsub_wakes_within_a_second() {
        let (tx, _) = broadcast::channel(64);
        let waiter = Arc::new(RunnerJobWaiter::new(tx));
        let pubsub = Arc::new(LocalCacheBackend::new(64));
        waiter.attach_pubsub(Arc::clone(&pubsub) as Arc<dyn PubSubBackend>);

        for _ in 0..50 {
            if waiter.pubsub_connected.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            waiter.pubsub_connected.load(Ordering::Acquire),
            "expected Pub/Sub subscriber to connect"
        );

        // 1. A 5-second idle wait must run at most 2 claim queries (not ~50 at 100ms intervals),
        //    and unrelated scopes must not wake this agent.
        let idle_attempts = Arc::new(AtomicUsize::new(0));
        let idle_pubsub = Arc::clone(&pubsub);
        let noise = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = idle_pubsub
                .publish(
                    RUNNER_JOB_PENDING_CHANNEL,
                    "resource-agent:other".to_string(),
                )
                .await;
        });
        let scopes = vec!["resource-agent:target".to_string()];
        let attempts_ref = Arc::clone(&idle_attempts);
        let res: Result<Option<()>, ()> = waiter
            .claim_with_long_poll(&scopes, 5, || {
                let count = Arc::clone(&attempts_ref);
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    Ok(None)
                }
            })
            .await;
        let _ = noise.await;
        assert_eq!(res, Ok(None));
        let count = idle_attempts.load(Ordering::SeqCst);
        assert!(
            count <= 2,
            "expected at most 2 claim queries during 5s idle wait with Pub/Sub, ran {count}"
        );

        // 2. Publishing on runner-job:pending for this agent's scope wakes it well under 1s.
        let ready = Arc::new(AtomicBool::new(false));
        let ready_bg = Arc::clone(&ready);
        let wake_pubsub = Arc::clone(&pubsub);
        let trigger = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            ready_bg.store(true, Ordering::Release);
            let _ = wake_pubsub
                .publish(
                    RUNNER_JOB_PENDING_CHANNEL,
                    "resource-agent:target".to_string(),
                )
                .await;
        });
        let started = Instant::now();
        let ready_ref = Arc::clone(&ready);
        let claimed: Result<Option<&'static str>, ()> = waiter
            .claim_with_long_poll(&scopes, 5, || {
                let flag = Arc::clone(&ready_ref);
                async move {
                    if flag.load(Ordering::Acquire) {
                        Ok(Some("claimed-job"))
                    } else {
                        Ok(None)
                    }
                }
            })
            .await;
        let _ = trigger.await;
        assert_eq!(claimed, Ok(Some("claimed-job")));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "expected wake-up under 1s, took {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn pg_notify_wakes_claim_waiter_without_pubsub_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let (tx, _) = broadcast::channel(64);
        let waiter = Arc::new(RunnerJobWaiter::new(tx));
        waiter.attach_pg_listener(pool.clone());

        for _ in 0..100 {
            if waiter.pg_connected.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            waiter.pg_connected.load(Ordering::Acquire),
            "expected PG LISTEN task to connect"
        );

        let scopes = vec!["k8s-agent:pg-target".to_string()];
        let ready = Arc::new(AtomicBool::new(false));
        let ready_bg = Arc::clone(&ready);
        let notify_pool = pool.clone();
        let trigger = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            ready_bg.store(true, Ordering::Release);
            let _ = sqlx::query("SELECT pg_notify($1, $2)")
                .bind(PG_RUNNER_JOB_PENDING_CHANNEL)
                .bind("k8s-agent:pg-target")
                .execute(&notify_pool)
                .await;
        });
        let started = Instant::now();
        let ready_ref = Arc::clone(&ready);
        let claimed: Result<Option<&'static str>, ()> = waiter
            .claim_with_long_poll(&scopes, 5, || {
                let flag = Arc::clone(&ready_ref);
                async move {
                    if flag.load(Ordering::Acquire) {
                        Ok(Some("pg-woken-job"))
                    } else {
                        Ok(None)
                    }
                }
            })
            .await;
        let _ = trigger.await;
        assert_eq!(claimed, Ok(Some("pg-woken-job")));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "expected PG NOTIFY wake-up under 1s, took {:?}",
            started.elapsed()
        );
        Ok(())
    }
}
