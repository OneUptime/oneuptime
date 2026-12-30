//! The approval of public notes: asking the people who approve them, asking again as who approves
//! changes (Node's `PublicNoteApprovalEngine.followUp`, `PublicNoteApproverChanges` and
//! `PublicNoteApprovalNotifications`), and what they decide ([`PublicNoteAsks::decide`]).
//!
//! While a project asks for its public notes to be approved, a note waits for one of its
//! approval steps, and the people that step asks are told: when the note is sent, when the step
//! before it is approved, and - since who approves can change while it waits - when the steps or
//! the members of a team change. Whichever it was, the same is done
//! ([`PublicNoteAsks::look_after`]), from the note, the steps and the teams as they are then:
//!
//! - the messages people got in chat that no longer ask what is true say what happened
//!   (`chat_copies`);
//! - whoever the step it waits for asks, and was not asked about it yet, is asked (`asks`,
//!   `requests`).
//!
//! Once it is approved by its last step, or rejected, whoever sent it is told (`answers`).
//!
//! Nothing here holds up, or fails, the save it follows. That a note was written or decided is
//! written down with it, and a job of the server asks and tells people (`notices`): whoever could
//! not be reached is asked by a later run, as long as the note still waits for them. A change of who
//! approves is followed up in the background, and what fails there is left to the same job.

mod answers;
mod asks;
mod chat_copies;
mod decisions;
mod describe;
mod feed;
mod notices;
mod presses;
mod requests;
mod waiting;
mod writes;

use crate::pg::pg_failed;
use crate::policy_runs::chat_people::PolicyChannels;
use crate::state::DomainError;
use chrono::{DateTime, Utc};
use ou_db_pg::{find_table, DbError, PgService};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_notifications::public_note_approval::PublicNoteKind;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_schema_ir::PgTableDescriptor;
use ou_workers::executors::public_note_notices::PublicNoteWritten;
use ou_workers::executors::workspace_summaries::workspace_bot_posts_of;
use ou_workers::user_notifications::UserNotificationService;
use ou_workers::ExecutorDeps;
use parking_lot::{Mutex, RwLock};
use sqlx::PgPool;
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;
use thiserror::Error;
use uuid::Uuid;

pub(crate) use chat_copies::{CopiesOfDeleted, Deleting};
pub(crate) use decisions::NOT_A_PERSON;
pub use decisions::{Approvers, NoteDecision, PublicNoteApprovalOutcome};
pub use describe::Standing;
pub(crate) use notices::LooksAfterNotes;
pub use waiting::NoteState;
pub(crate) use waiting::{is_approval_required, Round};
pub(crate) use writes::{dropped_edit, waiting, UPDATE_MESSAGE_COLUMN, UPDATE_STATUS_COLUMN};

/// The waiting notes of a project a change of who approves is followed up for at most: the ones
/// changed last (`MAX_NOTES_PER_PASS`).
const MAX_NOTES_PER_PASS: usize = 50;

/// Which public notes a project's approval steps are for (`PublicNoteApprovalEventType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum ApprovalEventType {
    /// Those of incidents and of incident episodes.
    Incident,
    /// Those of scheduled maintenance events.
    ScheduledMaintenance,
}

impl ApprovalEventType {
    const ALL: [Self; 2] = [Self::Incident, Self::ScheduledMaintenance];

    /// The kinds of note it is for.
    const fn note_kinds(self) -> &'static [PublicNoteKind] {
        match self {
            Self::Incident => &[PublicNoteKind::Incident, PublicNoteKind::IncidentEpisode],
            Self::ScheduledMaintenance => &[PublicNoteKind::ScheduledMaintenance],
        }
    }

    /// The one `value` names, as a step keeps it.
    pub(crate) fn from_value(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|event_type| {
            event_type
                .note_kinds()
                .iter()
                .any(|kind| kind.approval_event_type() == value)
        })
    }
}

/// Who approves one kind of a project's notes changed (`PublicNoteApproverChange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ApproverChange {
    pub(crate) project_id: Uuid,
    pub(crate) event_type: ApprovalEventType,
}

/// What kept a note from being looked after, which is then done later.
#[derive(Debug, Error)]
enum AskError {
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error(transparent)]
    Domain(#[from] DomainError),
    /// None of the methods took it by which a person is told, this many.
    #[error("none of {0} methods took it")]
    NotTaken(u64),
}

impl From<AskError> for DomainError {
    fn from(error: AskError) -> Self {
        match error {
            AskError::Sql(error) => pg_failed("the approval of public notes", error),
            AskError::Db(error) => error.into(),
            AskError::Domain(error) => error,
            error @ AskError::NotTaken(_) => DomainError::Internal(error.to_string()),
        }
    }
}

fn table_named(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

/// The table of the notes of `kind`.
fn table_of(kind: PublicNoteKind) -> Result<&'static PgTableDescriptor, DbError> {
    table_named(kind.note_table())
}

/// Asks the people who approve public notes, decides for them, and keeps what it asked them in
/// chat up to date. One of it is shared by whatever writes notes, their approval steps or the
/// teams those name, and by whatever takes a decision.
#[derive(Clone)]
pub struct PublicNoteAsks(Arc<Parts>);

struct Parts {
    pool: PgPool,
    service: Arc<PgService>,
    notifications: UserNotificationService,
    feeds: RecordFeeds,
    posts: WorkspaceBotPosts,
    /// Signs what a chat message's Approve and Reject carry; without it, approvers are asked in
    /// chat as about anything else, without buttons.
    token_signing_key: RwLock<Option<String>>,
    /// The projects being followed up, and whether to do it once more when that is done.
    passes: Mutex<HashMap<ApproverChange, bool>>,
}

impl std::fmt::Debug for PublicNoteAsks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PublicNoteAsks").finish_non_exhaustive()
    }
}

impl PublicNoteAsks {
    /// Asks through `notifications`, naming records as `channels` links them, and replaces the
    /// messages people got in chat through `posts`.
    pub(crate) fn new(
        pool: PgPool,
        notifications: UserNotificationService,
        channels: &PolicyChannels,
        posts: WorkspaceBotPosts,
    ) -> Self {
        Self(Arc::new(Parts {
            pool,
            service: Arc::clone(&channels.service),
            notifications,
            feeds: RecordFeeds::new(
                channels.dashboard_url.clone(),
                Arc::clone(&channels.workspaces),
            ),
            posts,
            token_signing_key: RwLock::new(None),
            passes: Mutex::new(HashMap::new()),
        }))
    }

    /// The approvals as a job knows them, through the worker's stores.
    pub fn from_executor_deps(deps: &ExecutorDeps) -> Self {
        let posts = deps
            .workspace_bot_posts
            .clone()
            .unwrap_or_else(|| workspace_bot_posts_of(deps));
        Self::new(
            deps.pool.clone(),
            UserNotificationService::from_executor_deps(deps),
            &PolicyChannels::from_executor_deps(deps),
            posts,
        )
    }

    /// Signs what the buttons of its chat messages carry with `key` from here on.
    pub(crate) fn set_token_signing_key(&self, key: &str) {
        *self.0.token_signing_key.write() = Some(key.to_string());
    }

    /// Somebody joined a team of these projects, or left one: a step that names the team asks
    /// its members as they are now (`afterTeamMembersChanged`). Returns at once.
    pub fn after_team_members_changed(&self, project_ids: &[Uuid]) {
        self.after_steps_changed(project_ids.iter().flat_map(|project_id| {
            ApprovalEventType::ALL.map(|event_type| ApproverChange {
                project_id: *project_id,
                event_type,
            })
        }));
    }

    /// The approval steps of these projects changed - one was added, moved or deleted: their
    /// waiting notes are followed up (`afterStepsChanged`). Returns at once.
    pub(crate) fn after_steps_changed(&self, changes: impl IntoIterator<Item = ApproverChange>) {
        for change in changes.into_iter().collect::<BTreeSet<_>>() {
            self.schedule(change);
        }
    }

    /// These steps were written - renamed, moved, or their people or teams changed
    /// (`afterStepsUpdated`). Whose they are is read in the background too.
    pub(crate) fn after_steps_updated(&self, step_ids: &[Uuid]) {
        if step_ids.is_empty() {
            return;
        }
        let (asks, step_ids) = (self.clone(), step_ids.to_vec());
        in_the_background(async move {
            let steps: Result<Vec<(Uuid, String)>, sqlx::Error> = sqlx::query_as(
                r#"SELECT DISTINCT "projectId", "eventType" FROM "PublicNoteApprovalStep"
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&step_ids)
            .fetch_all(&asks.0.pool)
            .await;
            match steps {
                Ok(steps) => asks.after_steps_changed(steps.into_iter().filter_map(
                    |(project_id, event_type)| {
                        Some(ApproverChange {
                            project_id,
                            event_type: ApprovalEventType::from_value(&event_type)?,
                        })
                    },
                )),
                Err(error) => {
                    tracing::error!(%error, "Public note approval: could not follow up the public notes waiting for approval steps that changed");
                }
            }
        });
    }

    /// Follows up the waiting notes of `change` in the background. While that runs, however many
    /// changes come, it is done once more when it is over, reading everything afresh.
    fn schedule(&self, change: ApproverChange) {
        match self.0.passes.lock().entry(change) {
            Entry::Occupied(mut running) => {
                *running.get_mut() = true;
                return;
            }
            Entry::Vacant(free) => {
                free.insert(false);
            }
        }
        let mut pass = Pass {
            asks: self.clone(),
            change,
            is_over: false,
        };
        in_the_background(async move {
            loop {
                pass.asks.follow_up(change).await;
                if !pass.goes_on() {
                    break;
                }
            }
        });
    }

    /// Looks after the notes of `change` that wait, the ones changed last first and one at a
    /// time (`followUpProject`). One that cannot be is left to its job, and the others go on.
    async fn follow_up(&self, change: ApproverChange) {
        let waiting = match self.notes_waiting(change).await {
            Ok(waiting) => waiting,
            Err(error) => {
                tracing::error!(project_id = %change.project_id, %error, "Public note approval: could not follow up the public notes waiting for approval after their approvers changed");
                return;
            }
        };
        for (kind, note_id) in waiting {
            let problem = match self.look_after(kind, note_id).await {
                Ok(not_asked) if not_asked.is_empty() => continue,
                Ok(not_asked) => format!("{} of them could not be told", not_asked.len()),
                Err(error) => error.to_string(),
            };
            tracing::warn!(project_id = %change.project_id, kind = kind.as_str(), %note_id, problem, "Public note approval: could not ask the new approvers of a waiting public note yet; they are asked later");
            let later = PublicNoteWritten { kind, note_id }.owed_now();
            if let Err(error) = later.write_down(&self.0.pool).await {
                tracing::error!(project_id = %change.project_id, kind = kind.as_str(), %note_id, %error, "Public note approval: could not write down that the new approvers of a waiting public note are still to be asked");
            }
        }
    }

    /// `findWaitingNotes`: at most [`MAX_NOTES_PER_PASS`], the ones changed last first.
    async fn notes_waiting(
        &self,
        change: ApproverChange,
    ) -> Result<Vec<(PublicNoteKind, Uuid)>, sqlx::Error> {
        // One more than a pass takes, which tells that there are more.
        let limit = i64::try_from(MAX_NOTES_PER_PASS.saturating_add(1)).unwrap_or(i64::MAX);
        let mut waiting = Vec::new();
        for kind in change.event_type.note_kinds() {
            let notes: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id", "updatedAt" FROM "{}"
                   WHERE "projectId" = $1 AND "approvalStatus" = 'WaitingForApproval'
                     AND "deletedAt" IS NULL
                   ORDER BY "updatedAt" DESC LIMIT $2"#,
                kind.note_table()
            )))
            .bind(change.project_id)
            .bind(limit)
            .fetch_all(&self.0.pool)
            .await?;
            waiting.extend(
                notes
                    .into_iter()
                    .map(|(id, changed_at)| (changed_at, *kind, id)),
            );
        }
        waiting.sort_by_key(|(changed_at, _, _)| std::cmp::Reverse(*changed_at));
        if waiting.len() > MAX_NOTES_PER_PASS {
            tracing::warn!(project_id = %change.project_id, "Public note approval: more than {MAX_NOTES_PER_PASS} public notes wait for approval in the project, so only the {MAX_NOTES_PER_PASS} changed most recently were followed up after their approvers changed");
            waiting.truncate(MAX_NOTES_PER_PASS);
        }
        Ok(waiting
            .into_iter()
            .map(|(_, kind, id)| (kind, id))
            .collect())
    }

    /// One note, as it is now: its chat messages that no longer ask what is true say what
    /// happened, which takes back the requests behind them, and whoever it waits for and was not
    /// asked yet is asked. Who could not be, and why.
    async fn look_after(
        &self,
        kind: PublicNoteKind,
        note_id: Uuid,
    ) -> Result<Vec<(Uuid, String)>, AskError> {
        let Some(note) = self.read_note(kind, note_id).await? else {
            return Ok(Vec::new());
        };
        self.replace_over(&note).await;
        self.ask(&note).await
    }
}

/// A pass over a project's waiting notes, while it runs. It makes room for the next one however
/// it ends.
struct Pass {
    asks: PublicNoteAsks,
    change: ApproverChange,
    is_over: bool,
}

impl Pass {
    /// Whether it was asked for once more while it ran. When it was not it is over, and the next
    /// change starts another: none falls between the two.
    fn goes_on(&mut self) -> bool {
        let mut passes = self.asks.0.passes.lock();
        if let Some(is_asked_again) = passes.get_mut(&self.change) {
            if std::mem::take(is_asked_again) {
                return true;
            }
        }
        passes.remove(&self.change);
        self.is_over = true;
        false
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        if !self.is_over {
            self.asks.0.passes.lock().remove(&self.change);
        }
    }
}

/// Runs `work` in the background: whoever saved something goes on at once.
fn in_the_background(work: impl Future<Output = ()> + Send + 'static) {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => {
            ou_runtime::requests::spawn_on(&runtime, work);
        }
        Err(error) => {
            tracing::error!(%error, "Public note approval: nothing runs in the background here, so nobody was asked");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::EnvSource;
    use ou_db_pg::workspace_messaging::WorkspaceMessagingRelay;
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use ou_model_hooks::DashboardUrl;
    use ou_workers::user_notifications::ChannelDispatcher;

    /// One whose database never answers.
    fn asks() -> Result<PublicNoteAsks, sqlx::Error> {
        let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none")?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let nothing_set = EnvSource::from_pairs::<[(&str, &str); 0], _, _>([]);
        let dispatcher = ChannelDispatcher::new(pool.clone(), None, &nothing_set, false, "");
        let channels = PolicyChannels {
            service: Arc::clone(&service),
            workspaces: Arc::new(WorkspaceMessagingRelay::new()),
            dashboard_url: DashboardUrl::new(true, "localhost"),
        };
        let posts = WorkspaceBotPosts::new(pool.clone(), service);
        let notifications = UserNotificationService::new(dispatcher);
        Ok(PublicNoteAsks::new(pool, notifications, &channels, posts))
    }

    #[tokio::test]
    async fn changes_that_come_while_a_project_is_followed_up_make_one_more_pass(
    ) -> Result<(), sqlx::Error> {
        let asks = asks()?;
        let change = ApproverChange {
            project_id: Uuid::from_u128(1),
            event_type: ApprovalEventType::Incident,
        };
        let started = || {
            asks.0.passes.lock().insert(change, false);
            Pass {
                asks: asks.clone(),
                change,
                is_over: false,
            }
        };
        let mut pass = started();
        asks.schedule(change);
        asks.schedule(change);
        assert!(pass.goes_on());
        assert!(!pass.goes_on());
        assert!(asks.0.passes.lock().is_empty());

        // One that is cut short makes room for the next as well.
        drop(started());
        assert!(asks.0.passes.lock().is_empty());
        Ok(())
    }

    #[test]
    fn a_kind_of_steps_is_for_the_notes_that_name_it() {
        assert_eq!(
            ApprovalEventType::from_value("Incident"),
            Some(ApprovalEventType::Incident)
        );
        assert_eq!(
            ApprovalEventType::from_value("ScheduledMaintenance"),
            Some(ApprovalEventType::ScheduledMaintenance)
        );
        assert_eq!(ApprovalEventType::from_value("Alert"), None);
        for event_type in ApprovalEventType::ALL {
            for kind in event_type.note_kinds() {
                assert_eq!(
                    ApprovalEventType::from_value(kind.approval_event_type()),
                    Some(event_type)
                );
            }
        }
    }
}
