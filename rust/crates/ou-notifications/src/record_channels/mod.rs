//! A record's channels in Slack, Microsoft Teams, Mattermost and Matrix: which rules open which
//! channels, who is invited, what is posted where, and when a channel is archived (Node's
//! `WorkspaceNotificationRuleService` and the workspace utilities around it).
//!
//! [`crate::workspace_messaging::LiveWorkspaceMessaging`] is what the hooks and jobs call; this is
//! what it does. [`crate::workspace_bot_posts`] sends each post.
//!
//! - [`rule`]: a rule as it is stored, and what it asks for.
//! - [`record`], [`reads`]: the record, and what one message about it reads, once.
//! - [`destination`]: where a message goes.
//! - [`channel_name`], [`open`], [`people`], [`invite`]: opening channels and inviting people.
//! - [`held`], [`message_json`]: other messages wait for the record's Created card.
//! - [`owed`]: what cannot be done yet is done by a job as soon as it can.
//! - [`post`], [`lead`], [`card`], [`card_lines`], [`live`]: posting, and editing what was posted.
//! - [`on_call_runs`]: the message that follows an on-call run.
//! - [`teams_on_call`]: who is on call, mentioned in a new Microsoft Teams channel.
//! - [`topic`], [`topic_text`]: the channels' topic.
//! - [`log`]: Notification Logs.
//! - [`rule_test`]: "Test Rule" of a rule, with no record.

pub(crate) mod card;
pub(crate) mod card_lines;
pub(crate) mod channel_lock;
pub(crate) mod channel_name;
pub(crate) mod destination;
pub(crate) mod held;
pub(crate) mod invite;
pub(crate) mod lead;
pub(crate) mod live;
pub(crate) mod log;
pub(crate) mod message_json;
pub(crate) mod notification_text;
pub(crate) mod on_call_runs;
pub(crate) mod open;
pub(crate) mod owed;
pub(crate) mod people;
pub(crate) mod post;
pub(crate) mod reads;
pub(crate) mod record;
pub(crate) mod rule;
pub(crate) mod rule_test;
pub(crate) mod teams_on_call;
pub(crate) mod topic;
pub(crate) mod topic_text;
pub(crate) mod video_calls;

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use ou_db_pg::workspace_messaging::{WorkspaceMessage, WorkspaceRecord, WorkspaceRecordChannel};
use ou_db_pg::PgService;
use ou_model_hooks::DashboardUrl;
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use sqlx::PgPool;
use tokio::sync::{oneshot, watch, Semaphore};
use uuid::Uuid;

use crate::workspace_bot_posts::{ChannelRefused, NewChannel, WorkspaceBotPosts};
use ou_runtime::again::until_it_works;
use reads::{Connection, Reads, Unread};

/// How many records' locks one server holds at once. Locks use PostgreSQL lease rows
/// (`ou_cron_leases`) instead of holding a database connection across workspace requests, and
/// each project is capped independently in [`channel_lock`] so one project cannot starve others
/// (#21687).
const LOCKS_AT_ONCE: usize = 256;

/// How long a change waits for another that is changing the same record's channels.
const LOCK_WAIT: Duration = Duration::from_secs(30);

/// The same for an on-call run's messages, which are drawn behind the job that asks: many runs
/// start at once when much goes wrong at once, and each has its turn.
const RUN_LOCK_WAIT: Duration = Duration::from_secs(300);

/// A per-record chat action queued to run behind the saving request in strict FIFO order (#21679).
pub(super) enum RecordTask {
    Post(Box<WorkspaceMessage>),
    Archive {
        record: WorkspaceRecord,
        markdown: String,
        done: oneshot::Sender<()>,
    },
}

/// What opens, posts in and archives records' channels.
#[derive(Clone)]
pub(crate) struct RecordChannels {
    pub(crate) pool: PgPool,
    pub(crate) service: Arc<PgService>,
    pub(crate) posts: WorkspaceBotPosts,
    pub(crate) public_base_url: String,
    dashboard: DashboardUrl,
    names: lead::Names,
    locks: Arc<Semaphore>,
    run_locks: Arc<Semaphore>,
    topics: topic::Waiting,
    /// The records whose Created card waits to be drawn again on this server.
    cards: Arc<Mutex<HashSet<String>>>,
    /// Per-record FIFO queues for async chat posts and channel archives (#21679).
    record_tasks: Arc<Mutex<HashMap<String, VecDeque<RecordTask>>>>,
    /// Active record-task queue count, updated under [`Self::record_tasks`] so callers can wait
    /// until every queued background delivery completes without polling or lost wakeups.
    record_tasks_active: Arc<watch::Sender<usize>>,
    /// What waits on this server for the job queue to take it.
    owed: owed::WaitingHere,
}

impl fmt::Debug for RecordChannels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordChannels")
            .field("public_base_url", &self.public_base_url)
            .field("posts", &self.posts)
            .finish_non_exhaustive()
    }
}

/// A record's channels, held against every other change of them on any server until it is dropped.
pub(crate) struct Lock {
    _held: channel_lock::HeldLock,
}

impl RecordChannels {
    pub(crate) fn new(
        pool: PgPool,
        service: Arc<PgService>,
        posts: WorkspaceBotPosts,
        public_base_url: impl Into<String>,
    ) -> Self {
        let public_base_url = public_base_url.into();
        let (scheme, host) = public_base_url
            .split_once("://")
            .unwrap_or(("http", &public_base_url));
        Self {
            pool,
            service,
            posts,
            dashboard: DashboardUrl::new(scheme == "https", host.trim_end_matches('/')),
            public_base_url,
            names: lead::Names::default(),
            locks: Arc::new(Semaphore::new(LOCKS_AT_ONCE)),
            run_locks: Arc::new(Semaphore::new(LOCKS_AT_ONCE)),
            topics: topic::Waiting::default(),
            cards: Arc::default(),
            record_tasks: Arc::default(),
            record_tasks_active: Arc::new(watch::channel(0).0),
            owed: owed::WaitingHere::default(),
        }
    }

    /// Enqueues `task` onto `record`'s per-record FIFO queue and spawns a background
    /// drainer if none is running for that record (#21679).
    pub(super) fn enqueue_record_task(&self, record: &WorkspaceRecord, task: RecordTask) {
        let key = format!(
            "{}:{}:{}",
            record.project_id,
            record.event_type.as_str(),
            record.id
        );
        let start = {
            let mut map = self.record_tasks.lock();
            let is_new = !map.contains_key(&key);
            map.entry(key.clone()).or_default().push_back(task);
            if is_new {
                let _ = self.record_tasks_active.send_replace(map.len());
            }
            is_new
        };
        if start {
            let this = self.clone();
            ou_runtime::requests::spawn(async move {
                this.drain_record_tasks(key).await;
            });
        }
    }

    /// Waits until every background post or archive queued on [`Self::record_tasks`] has finished.
    #[cfg(any(test, feature = "testkit"))]
    pub(crate) async fn finish_queued_tasks(&self) {
        let mut rx = self.record_tasks_active.subscribe();
        let _ = rx.wait_for(|count| *count == 0).await;
    }

    async fn drain_record_tasks(&self, key: String) {
        loop {
            let next = {
                let mut map = self.record_tasks.lock();
                let front = map.get_mut(&key).and_then(VecDeque::pop_front);
                if front.is_none() {
                    map.remove(&key);
                    let _ = self.record_tasks_active.send_replace(map.len());
                }
                front
            };
            let Some(task) = next else {
                return;
            };
            match task {
                RecordTask::Post(message) => {
                    let _ = self.post_message(&message).await;
                }
                RecordTask::Archive {
                    record,
                    markdown,
                    done,
                } => {
                    self.do_or_owe(owed::Owed::Archive { record, markdown })
                        .await;
                    let _ = done.send(());
                }
            }
        }
    }

    /// How long changes of a record settle before its channels' topic follows them.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub(crate) fn with_settle_time(mut self, settle: Duration) -> Self {
        self.topics = self.topics.with_settle_time(settle);
        self
    }

    /// Draws a record's Created cards again in the background: once, for changes made before it
    /// reads the record.
    pub(crate) fn refresh_card_soon(&self, record: &WorkspaceRecord) {
        let Some(key) = live::announcement_key(record) else {
            return;
        };
        if !self.cards.lock().insert(key.clone()) {
            return;
        }
        let (this, record) = (self.clone(), record.clone());
        ou_runtime::requests::spawn(async move {
            // What changes from here on is drawn by the next one.
            this.cards.lock().remove(&key);
            let drawn = until_it_works("drawing a record's Created card again", || {
                this.refresh_card(&record)
            });
            if let Err(error) = drawn.await {
                tracing::error!(
                    record_id = %record.id,
                    error = %error,
                    "a record's Created card could not be drawn again"
                );
            }
        });
    }

    /// The project's connections a message can be posted through: those that hold a token. None for
    /// a project blocked by a master admin, which posts nothing. They are read at once: a project
    /// without any costs one read.
    pub(crate) async fn connections(&self, project_id: &str) -> Result<Vec<Connection>, Unread> {
        let Ok(id) = Uuid::try_parse(project_id) else {
            return Ok(Vec::new());
        };
        let connections: Vec<Connection> = self
            .posts
            .project_auths(id)
            .await
            .map_err(Unread::of(reads::CONNECTIONS))?
            .into_iter()
            .filter(|(_, auth)| !auth.auth_token.trim().is_empty())
            .map(|(workspace_type, auth)| Connection {
                workspace_type,
                auth,
            })
            .collect();
        if connections.is_empty() {
            return Ok(connections);
        }
        let is_blocked = self.posts.read_is_blocked(id).await;
        if is_blocked.map_err(Unread::of(reads::PROJECT))? {
            tracing::debug!(
                project_id,
                "a blocked project's records open no channel and post nothing"
            );
            return Ok(Vec::new());
        }
        Ok(connections)
    }

    /// What a message about a record reads. None when there is nowhere to post it - no workspace is
    /// connected - or the record is gone.
    pub(crate) async fn read(&self, record: &WorkspaceRecord) -> Result<Option<Reads>, Unread> {
        let connections = self.connections(&record.project_id).await?;
        if connections.is_empty() {
            return Ok(None);
        }
        Reads::read(&self.pool, record, connections).await
    }

    /// Holds what `key` names against other changes of it, on any server, using a PostgreSQL
    /// lease lock (`ou_cron_leases`) without holding a database connection across workspace calls
    /// (#21687).
    pub(crate) async fn lock(&self, key: &str) -> Option<Lock> {
        self.lock_among(&self.locks, None, LOCK_WAIT, key).await
    }

    /// Holds what `key` names against other changes of it, on any server, bounded per project so
    /// one project's slow workspace never consumes another project's turns (#21687).
    pub(crate) async fn lock_for_project(&self, project_id: &str, key: &str) -> Option<Lock> {
        self.lock_among(&self.locks, Some(project_id), LOCK_WAIT, key)
            .await
    }

    /// [`Self::lock_for_project`] for what is done again later when it cannot be held now.
    async fn lock_for_project_or_again(&self, project_id: &str, key: &str) -> Result<Lock, Unread> {
        let lock = self.lock_for_project(project_id, key).await;
        lock.ok_or_else(|| Unread::of("a record's messages")("another change still holds them"))
    }

    /// Holds an on-call run's messages. Posting them changes what a record's lock holds too, so
    /// these are counted on their own: a run never waits for a place another one has.
    async fn lock_run(&self, project_id: &str, key: &str) -> Option<Lock> {
        self.lock_among(&self.run_locks, Some(project_id), RUN_LOCK_WAIT, key)
            .await
    }

    async fn lock_among(
        &self,
        locks: &Arc<Semaphore>,
        project_id: Option<&str>,
        wait: Duration,
        key: &str,
    ) -> Option<Lock> {
        let wait = channel_lock::effective_wait(wait);
        let permit = match Arc::clone(locks).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => match tokio::time::timeout(wait, Arc::clone(locks).acquire_owned())
                .outside()
                .await
            {
                Ok(Ok(permit)) => permit,
                _ => {
                    tracing::warn!(
                        project_id,
                        key,
                        wait_ms = wait.as_millis(),
                        "record channel lock waited too long for a server concurrency slot"
                    );
                    return None;
                }
            },
        };
        let held = channel_lock::acquire(&self.pool, permit, project_id, wait, key).await?;
        Some(Lock { _held: held })
    }

    /// Opens one channel in a workspace.
    async fn create_channel(
        &self,
        project_id: &str,
        connection: &Connection,
        name: &str,
        is_private: bool,
        team_id: Option<&str>,
    ) -> Result<WorkspaceRecordChannel, ChannelRefused> {
        let NewChannel { id, name, team_id } = self
            .posts
            .create_channel(
                Uuid::try_parse(project_id).unwrap_or_default(),
                connection.workspace_type,
                &connection.auth,
                name,
                is_private,
                team_id,
            )
            .await?;
        let mut channel = WorkspaceRecordChannel::new(connection.workspace_type, id, name);
        channel.team_id = team_id;
        Ok(channel)
    }
}

#[cfg(test)]
mod wave_d_tests;
