//! Pages the first level of a run as soon as the run is written, or stops waiting (Node's
//! `OnCallDutyPolicyExecutionLogService.onCreateSuccess` and `startWaitingRun`).
//!
//! Whoever writes the run - a request, a monitor's check, a job, on whichever server - hands it
//! to its server's [`RunStarter`] and waits for nothing: a slow provider holds up the page it
//! sends and no answer. The minute job (`ExecutePendingExecutions`) pages what a server that
//! stopped, or a start that failed, left behind. It claims a run as the starter does, so each
//! level is paged once.

use crate::domain_jobs::acknowledge_episodes_of;
use crate::escalation::EscalationEngine;
use crate::on_their_way;
use crate::paging_feed::PagingFeed;
use crate::policy_runs::execute_pending::{
    process_pending_run, read_run, ExecutePendingDeps, PendingRunRow, PendingRunsExecuted,
};
use crate::policy_runs::run_message::RunMessageConfig;
use crate::record_on_call::{answer_own_pages, AcknowledgedBy, RecordStateChange};
use crate::state::{NotificationDispatcher, OnCallStore, SystemClock};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::on_call_run_feed::{OnCallRunFeedNews, OnCallRunFeedTeller};
use ou_db_pg::{PgService, StepsLeft};
use sqlx::PgPool;
use std::sync::{Arc, OnceLock};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use uuid::Uuid;

/// How many runs a server starts at the same time: enough for a storm of incidents, and few
/// enough to leave the requests their database connections.
const STARTED_AT_ONCE: usize = 8;

/// Whose turn it is to be started.
static TURNS: Semaphore = Semaphore::const_new(STARTED_AT_ONCE);

/// Starts runs that are due now.
#[derive(Clone)]
pub struct RunStarter {
    pool: PgPool,
    service: Arc<PgService>,
    cache: Arc<dyn CacheBackend>,
    oncall_store: Arc<dyn OnCallStore>,
    dispatcher: Arc<dyn NotificationDispatcher>,
    run_messages: RunMessageConfig,
}

impl std::fmt::Debug for RunStarter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunStarter").finish_non_exhaustive()
    }
}

impl RunStarter {
    /// A starter that pages through `dispatcher`, over the same store and cache as the minute
    /// job, and writes records through `service`.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        cache: Arc<dyn CacheBackend>,
        oncall_store: Arc<dyn OnCallStore>,
        dispatcher: Arc<dyn NotificationDispatcher>,
        run_messages: RunMessageConfig,
    ) -> Self {
        Self {
            pool,
            service,
            cache,
            oncall_store,
            dispatcher,
            run_messages,
        }
    }

    /// Pages the first level of each of the runs `run_ids` that is due: one that is held, or
    /// that somebody else started, is left as it is. A record's responders are paged at the
    /// same time, and its observers once they were (`executeOnCallDutyPoliciesAsync`).
    pub async fn start(&self, run_ids: &[Uuid]) {
        let mut responders = Vec::new();
        let mut observers = Vec::new();
        for run_id in run_ids {
            match read_run(&self.pool, *run_id).await {
                Ok(Some(run)) if run.status == "Scheduled" => {
                    if run.is_observer_page {
                        observers.push(run);
                    } else {
                        responders.push(run);
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::error!(%run_id, %error, "Could not start an on-call run at once; the job that runs every minute starts it");
                }
            }
        }
        self.page_first_levels(responders).await;
        self.page_first_levels(observers).await;
    }

    /// Whoever acknowledged a record with `change` answers their own pages about it, of those
    /// written up to `up_to`, when given. One that cannot be answered is `left`.
    async fn answer_pages(
        &self,
        change: RecordStateChange,
        up_to: Option<DateTime<Utc>>,
        left: &StepsLeft,
    ) {
        let Some(user_id) = change.changed_by_user_id else {
            return;
        };
        let engine = EscalationEngine::new(
            Arc::clone(&self.oncall_store),
            Arc::clone(&self.dispatcher),
            Arc::new(SystemClock),
        );
        let acknowledged = AcknowledgedBy {
            kind: change.kind,
            project_id: change.project_id,
            record_id: change.record_id,
            user_id,
        };
        answer_own_pages(&self.pool, &engine, acknowledged, up_to, left).await;
    }

    async fn page_first_levels(&self, runs: Vec<PendingRunRow>) {
        let mut paging = JoinSet::new();
        for run in runs {
            let starter = self.clone();
            ou_runtime::requests::spawn_in(&mut paging, async move {
                starter.page_first_level(&run).await;
            });
        }
        while let Some(paged) = paging.join_next().await {
            if let Err(error) = paged {
                tracing::error!(%error, "Starting an on-call run stopped part way; the job that runs every minute goes on with it");
            }
        }
    }

    async fn page_first_level(&self, run: &PendingRunRow) {
        let _turn = TURNS.acquire().await;
        let deps = ExecutePendingDeps {
            pool: &self.pool,
            cache: self.cache.as_ref(),
            oncall_store: Arc::clone(&self.oncall_store),
            dispatcher: Arc::clone(&self.dispatcher),
            run_message_config: &self.run_messages,
        };
        let mut summary = PendingRunsExecuted::default();
        // On the heap: it is large, and a debug build's stack is not.
        Box::pin(process_pending_run(
            &deps,
            run,
            None,
            Utc::now(),
            &mut summary,
        ))
        .await;
    }
}

/// Where the app puts its [`RunStarter`] once it is built: the hooks that write runs are
/// registered before there is one.
#[derive(Debug, Clone, Default)]
pub struct RunStarterRelay(Arc<OnceLock<Arc<RunStarter>>>);

impl RunStarterRelay {
    /// Puts `starter` here; `false` when one was put here before, which stays.
    pub fn fill(&self, starter: Arc<RunStarter>) -> bool {
        self.0.set(starter).is_ok()
    }

    /// Whether a starter was put here.
    pub fn is_filled(&self) -> bool {
        self.0.get().is_some()
    }

    /// Answers the pages about a record of whoever acknowledged it with `change`, which their
    /// acknowledgement of the record did not end yet: those written up to `up_to`, when given. One
    /// that cannot be answered is `left`.
    pub(crate) async fn answer_pages(
        &self,
        change: RecordStateChange,
        up_to: Option<DateTime<Utc>>,
        left: &StepsLeft,
    ) {
        if let Some(starter) = self.0.get() {
            starter.answer_pages(change, up_to, left).await;
        }
    }

    /// Acknowledges, behind whoever changed the state of an incident or an alert, the episodes
    /// it is in, once all their records are acknowledged: their own policies stop paging.
    /// Without a starter the job that runs every minute does. A new record is in none yet.
    pub(crate) fn acknowledge_episodes_in_background(&self, change: RecordStateChange) {
        let starter = self.0.get();
        if let Some(starter) = starter.filter(|_| change.previous_state_id.is_some()) {
            let starter = Arc::clone(starter);
            on_their_way::start(async move {
                acknowledge_episodes_of(&starter.pool, &starter.service, change).await;
            });
        }
    }

    /// Starts `run_ids` behind whoever wrote them, who told the record's feed of them first.
    /// Without a starter they wait for the job that runs every minute.
    pub fn start_in_background(&self, run_ids: Vec<Uuid>) {
        if let Some(starter) = self.0.get().filter(|_| !run_ids.is_empty()) {
            start_behind(starter, run_ids);
        }
    }
}

fn start_behind(starter: &Arc<RunStarter>, run_ids: Vec<Uuid>) {
    let starter = Arc::clone(starter);
    on_their_way::start(async move { starter.start(&run_ids).await });
}

/// What the crates this one stands on tell of a run they wrote or let go of: the record's feed
/// says so, and the run pages its first level.
#[derive(Debug)]
pub struct RunTeller {
    feed: PagingFeed,
    starter: Arc<RunStarter>,
}

impl RunTeller {
    /// Tells `feed`, then has `starter` start the run.
    pub fn new(feed: PagingFeed, starter: Arc<RunStarter>) -> Self {
        Self { feed, starter }
    }
}

#[async_trait]
impl OnCallRunFeedTeller for RunTeller {
    async fn tell_run(&self, run_id: Uuid, news: OnCallRunFeedNews) {
        OnCallRunFeedTeller::tell_run(&self.feed, run_id, news).await;
        match news {
            OnCallRunFeedNews::Created | OnCallRunFeedNews::StartedFromWaiting => {
                start_behind(&self.starter, vec![run_id]);
            }
            OnCallRunFeedNews::StatusWritten => {}
        }
    }

    async fn recover_waiting_run(&self, run_id: Uuid) {
        self.feed.recover_waiting_run(run_id).await;
    }

    fn draw_run(&self, run_id: Uuid) {
        self.feed.draw_run(run_id);
    }
}
