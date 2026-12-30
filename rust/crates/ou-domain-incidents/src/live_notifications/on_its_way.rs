//! What says that a notification is still on its way. The server that sends it notes so on its
//! row every few seconds, also while it stands in line behind many others, and the job that
//! sends again what was cut off leaves it alone (`policy_runs::user_on_call_pending`).

use parking_lot::Mutex;
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// How often it is noted: a notification counts as cut off after a minute without a note.
const NOTED_EVERY: Duration = Duration::from_secs(15);

static ON_THEIR_WAY: LazyLock<Mutex<OnTheirWay>> = LazyLock::new(Mutex::default);

#[derive(Default)]
struct OnTheirWay {
    notifications: HashSet<Uuid>,
    /// What notes them; it ends once none is on its way.
    notes: Option<JoinHandle<()>>,
}

/// A notification this server sends: on its way until this is dropped, also when the send breaks
/// or is cut off.
pub(super) struct OnItsWay(Uuid);

impl OnItsWay {
    pub(super) fn start(pool: &PgPool, notification: Uuid) -> Self {
        let mut on_their_way = ON_THEIR_WAY.lock();
        on_their_way.notifications.insert(notification);
        if on_their_way
            .notes
            .as_ref()
            .is_none_or(JoinHandle::is_finished)
        {
            on_their_way.notes = Some(tokio::spawn(note_them(pool.clone())));
        }
        Self(notification)
    }
}

impl Drop for OnItsWay {
    fn drop(&mut self) {
        ON_THEIR_WAY.lock().notifications.remove(&self.0);
    }
}

/// The notifications this server sends right now.
pub(crate) fn sent_right_now() -> Vec<Uuid> {
    ON_THEIR_WAY.lock().notifications.iter().copied().collect()
}

async fn note_them(pool: PgPool) {
    loop {
        tokio::time::sleep(NOTED_EVERY).await;
        let notifications: Vec<Uuid> = {
            let mut on_their_way = ON_THEIR_WAY.lock();
            if on_their_way.notifications.is_empty() {
                on_their_way.notes = None;
                return;
            }
            on_their_way.notifications.iter().copied().collect()
        };
        if let Err(error) = note(&pool, &notifications).await {
            tracing::warn!(%error, "Could not note which notifications of on-call pages are still on their way");
        }
    }
}

/// Notes on the rows of `notifications` that are "Sending" that they are on their way. A row that
/// somebody else writes at this moment is left out: nobody has to wait for a note.
async fn note(pool: &PgPool, notifications: &[Uuid]) -> Result<u64, sqlx::Error> {
    let noted = sqlx::query(
        r#"UPDATE "UserOnCallLogTimeline"
           SET "updatedAt" = clock_timestamp()
           WHERE "_id" IN (
               SELECT "_id" FROM "UserOnCallLogTimeline"
               WHERE "_id" = ANY($1) AND "status" = 'Sending' AND "deletedAt" IS NULL
               FOR UPDATE SKIP LOCKED
           )"#,
    )
    .bind(notifications)
    .execute(pool)
    .await?;
    Ok(noted.rows_affected())
}
