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
//! - [`post`], [`lead`], [`card`], [`card_lines`], [`live`]: posting, and editing what was posted.
//! - [`on_call_runs`]: the message that follows an on-call run.
//! - [`teams_on_call`]: who is on call, mentioned in a new Microsoft Teams channel.
//! - [`topic`], [`topic_text`]: the channels' topic.
//! - [`log`]: Notification Logs.
//! - [`rule_test`]: "Test Rule" of a rule, with no record.

pub(crate) mod card;
pub(crate) mod card_lines;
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

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use ou_db_pg::workspace_messaging::{WorkspaceRecord, WorkspaceRecordChannel, WorkspaceType};
use ou_db_pg::PgService;
use ou_model_hooks::DashboardUrl;
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::workspace_bot_posts::{ChannelRefused, NewChannel, WorkspaceBotPosts};
use reads::{Connection, Reads};

/// How many records' locks one server holds at once. Each holds a database connection while a
/// workspace answers, so they never take the pool from everything else.
const LOCKS_AT_ONCE: usize = 2;

/// How long a change waits for another that is changing the same record's channels.
const LOCK_WAIT: Duration = Duration::from_secs(30);

/// The same for an on-call run's messages, which are drawn behind the job that asks: many runs
/// start at once when much goes wrong at once, and each has its turn.
const RUN_LOCK_WAIT: Duration = Duration::from_secs(300);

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
    _transaction: Transaction<'static, Postgres>,
    _permit: OwnedSemaphorePermit,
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
        }
    }

    /// How long changes of a record settle before its channels' topic follows them.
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
            if let Err(error) = this.refresh_card(&record).await {
                tracing::error!(
                    record_id = %record.id,
                    error = %error,
                    "a record's Created card could not be drawn again"
                );
            }
        });
    }

    /// The project's connections a message can be posted through: those that hold a token. None for
    /// a project blocked by a master admin, which posts nothing.
    pub(crate) async fn connections(&self, project_id: &str) -> Vec<Connection> {
        let Ok(id) = Uuid::try_parse(project_id) else {
            return Vec::new();
        };
        let mut connections = Vec::new();
        for workspace_type in WorkspaceType::ALL {
            match self.posts.project_auth(id, workspace_type).await {
                Ok(Some(auth)) if !auth.auth_token.trim().is_empty() => {
                    connections.push(Connection {
                        workspace_type,
                        auth,
                    });
                }
                Ok(_) => {}
                Err(error) => tracing::error!(
                    project_id,
                    workspace = workspace_type.as_str(),
                    error = %error,
                    "a project's workspace connection could not be read"
                ),
            }
        }
        if !connections.is_empty() && self.posts.is_project_blocked(id).await {
            tracing::debug!(
                project_id,
                "a blocked project's records open no channel and post nothing"
            );
            return Vec::new();
        }
        connections
    }

    /// What a message about a record reads. None when there is nowhere to post it - no workspace is
    /// connected - the record is gone, or it cannot be read, which is logged.
    pub(crate) async fn read(&self, record: &WorkspaceRecord) -> Option<Reads> {
        let connections = self.connections(&record.project_id).await;
        if connections.is_empty() {
            return None;
        }
        Reads::read(&self.pool, record, connections)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(
                    event_type = record.event_type.as_str(),
                    record_id = %record.id,
                    error = %error,
                    "a record could not be read to post about it in its channels"
                );
                None
            })
    }

    /// Holds what `key` names against other changes of it, on any server. None when another change
    /// still holds it after [`LOCK_WAIT`].
    pub(crate) async fn lock(&self, key: &str) -> Option<Lock> {
        self.lock_among(&self.locks, LOCK_WAIT, key).await
    }

    /// Holds an on-call run's messages. Posting them changes what a record's lock holds too, so
    /// these are counted on their own: a run never waits for a place another one has.
    async fn lock_run(&self, key: &str) -> Option<Lock> {
        self.lock_among(&self.run_locks, RUN_LOCK_WAIT, key).await
    }

    async fn lock_among(&self, locks: &Arc<Semaphore>, wait: Duration, key: &str) -> Option<Lock> {
        let permit = match Arc::clone(locks).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => tokio::time::timeout(wait, Arc::clone(locks).acquire_owned())
                .outside()
                .await
                .ok()?
                .ok()?,
        };
        let held = async {
            let mut transaction = self.pool.begin().await?;
            sqlx::query("SELECT set_config('lock_timeout', $1, TRUE)")
                .bind(format!("{}ms", wait.as_millis()))
                .execute(&mut *transaction)
                .await?;
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(format!("workspace-record-channels:{key}"))
                .execute(&mut *transaction)
                .await?;
            Ok::<_, sqlx::Error>(transaction)
        };
        match held.await {
            Ok(transaction) => Some(Lock {
                _transaction: transaction,
                _permit: permit,
            }),
            Err(error) => {
                tracing::warn!(
                    key,
                    error = %error,
                    "a record's channels are being changed by another change; they are left to it"
                );
                None
            }
        }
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
