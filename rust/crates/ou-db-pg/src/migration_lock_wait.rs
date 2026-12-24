//! Whether a migration waits for a lock, and which session holds it, for the line it says every
//! 30 seconds (`migration_progress`).
//!
//! The migration's own connection is busy with it. Another of the pool looks for its session in
//! `pg_stat_activity`, and `pg_blocking_pids` names who holds the lock it waits for: a `psql` left
//! in a transaction, a report, a backup. A migration that waits a few seconds at most for a lock
//! is rolled back then and tried again later, so a look every 30 seconds would seldom find it
//! waiting. It is looked at all the while, and who held the lock at the last try is remembered.

use crate::migration_progress::format_migration_duration;
use parking_lot::Mutex;
use sqlx::{PgConnection, PgPool, Row};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// How often a migration's session is looked at. One that waits for a lock for less than twice
/// that long is looked at more often, so that each of its waits is seen.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// It is never looked at more often than this.
const LOOK_EVERY_AT_LEAST: Duration = Duration::from_millis(50);

/// How long one look may take.
const LOOK_WITHIN: Duration = Duration::from_secs(5);

/// How much of a name that another program gave its session a line of the log holds.
const NAME_LENGTH: usize = 60;

/// The migration's session, and each that holds the lock it waits for, the oldest transaction
/// first. No row when there is no such session.
const LOOK: &str = r#"SELECT a.wait_event_type IS NOT DISTINCT FROM 'Lock' AS "waitsForLock",
       holder.pid AS "pid", b.application_name AS "application", b.state AS "state",
       floor(extract(epoch FROM now() - b.xact_start))::bigint AS "openFor"
  FROM pg_stat_activity a
  LEFT JOIN LATERAL (SELECT DISTINCT unnest(pg_blocking_pids(a.pid)) AS pid
                      WHERE a.wait_event_type = 'Lock') holder ON true
  LEFT JOIN pg_stat_activity b ON b.pid = holder.pid
 WHERE a.pid = $1
 ORDER BY b.xact_start NULLS LAST, holder.pid"#;

/// A session that holds a lock a migration waits for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockHolder {
    /// Its number in PostgreSQL; 0 stands for a prepared transaction, which has no session.
    pub pid: i32,
    /// What it calls itself (`application_name`).
    pub application: Option<String>,
    /// What it does (`state`), such as `idle in transaction`.
    pub state: Option<String>,
    /// How long its transaction is open.
    pub open_for: Option<Duration>,
}

/// `pid 4321 ("psql", idle in transaction, in a transaction open 12m00s)`: what PostgreSQL tells.
impl fmt::Display for LockHolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.pid == 0 {
            return f.write_str("a prepared transaction, which pg_prepared_xacts lists");
        }
        let known = [
            printable(self.application.as_deref()).map(|name| format!("\"{name}\"")),
            printable(self.state.as_deref()),
            self.open_for
                .map(|open| format!("in a transaction open {}", format_migration_duration(open))),
        ];
        let known: Vec<String> = known.into_iter().flatten().collect();
        write!(f, "pid {}", self.pid)?;
        if known.is_empty() {
            return Ok(());
        }
        write!(f, " ({})", known.join(", "))
    }
}

/// What a line of the log takes of a name that another program gave its session.
fn printable(name: Option<&str>) -> Option<String> {
    let name: String = name?
        .chars()
        .filter(|c| !c.is_control() && *c != '"')
        .collect();
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let shown: String = name.chars().take(NAME_LENGTH).collect();
    let cut = if shown.len() < name.len() { "..." } else { "" };
    Some(format!("{shown}{cut}"))
}

/// `pid 4321 (...) and 2 other sessions`, or none when nobody is known to hold the lock.
fn described(holders: &[LockHolder]) -> Option<String> {
    let (first, others) = holders.split_first()?;
    Some(match others.len() {
        0 => first.to_string(),
        1 => format!("{first} and 1 other session"),
        others => format!("{first} and {others} other sessions"),
    })
}

/// What a migration that waits for a lock says, with who holds it where PostgreSQL tells. Both
/// doctors read its first words.
pub fn waiting_clause(holders: &[LockHolder]) -> String {
    match described(holders) {
        Some(holders) => format!("waiting for a lock held by {holders}"),
        None => "waiting for a lock".to_string(),
    }
}

/// How the statements of a migration wait for locks, as far as that can be told.
#[derive(Debug, Clone)]
pub struct LockWaits(Waits);

#[derive(Debug, Clone)]
enum Waits {
    /// One session runs them, and is looked at.
    InSession(Arc<Watched>),
    /// None of them waits longer for a lock.
    AtMost(Duration),
    Unknown,
}

/// The session a migration runs in.
#[derive(Debug)]
struct Watched {
    pool: PgPool,
    pid: i32,
    look_every: Duration,
    seen: Mutex<Seen>,
}

/// What the looks at a session found.
#[derive(Debug, Default)]
struct Seen {
    /// What it did at the last look; none when that failed.
    last: Option<Doing>,
    /// Who held the lock it waited for, the last time it was seen waiting.
    holder: Option<String>,
    /// While it waits for its next try: how often it was rolled back for a lock, and how long it
    /// is tried in all.
    next_try: Option<(u32, Duration)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Doing {
    Runs,
    /// Waits for a lock which these hold.
    Waits(Vec<LockHolder>),
}

impl LockWaits {
    /// It cannot be told.
    pub fn unknown() -> Self {
        Self(Waits::Unknown)
    }

    /// The waits of a migration that writes through `pool`, in no session of its own: its
    /// statements give up a lock after the `lock_timeout` that the connections of the pool have.
    pub async fn of_pool(pool: &PgPool) -> Self {
        let most: Result<i64, sqlx::Error> = sqlx::query_scalar(
            "SELECT setting::bigint FROM pg_settings WHERE name = 'lock_timeout'",
        )
        .fetch_one(pool)
        .await;
        match most.map(u64::try_from) {
            Ok(Ok(most)) if most > 0 => Self(Waits::AtMost(Duration::from_millis(most))),
            _ => Self::unknown(),
        }
    }

    /// The waits of a migration that runs on `conn`, looked at through `pool`: often enough to see
    /// the wait of a statement that gives up a lock after `lock_timeout`.
    pub(crate) async fn of_session(
        conn: &mut PgConnection,
        pool: &PgPool,
        lock_timeout: Option<Duration>,
    ) -> Self {
        let pid: Result<i32, sqlx::Error> = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *conn)
            .await;
        let Ok(pid) = pid else {
            return Self::unknown();
        };
        let look_every = lock_timeout.map_or(LOOK_EVERY, |timeout| {
            (timeout / 2).clamp(LOOK_EVERY_AT_LEAST, LOOK_EVERY)
        });
        Self(Waits::InSession(Arc::new(Watched {
            pool: pool.clone(),
            pid,
            look_every,
            seen: Mutex::default(),
        })))
    }

    /// Looks at the migration's session again and again, until this is dropped.
    pub(crate) async fn watch(&self) {
        let Waits::InSession(watched) = &self.0 else {
            return;
        };
        loop {
            tokio::time::sleep(watched.look_every).await;
            let look = look_at(&watched.pool, watched.pid);
            let found = tokio::time::timeout(LOOK_WITHIN, look).await;
            watched
                .seen
                .lock()
                .note(found.ok().and_then(Result::ok).flatten());
        }
    }

    /// What a migration that still runs says of its locks; nothing when it cannot be told.
    pub(crate) fn clause(&self) -> Option<String> {
        match &self.0 {
            Waits::InSession(watched) => watched.seen.lock().clause(),
            Waits::AtMost(most) => Some(format!(
                "not held up by a lock: none of its statements waits more than {} for one",
                format_migration_duration(*most)
            )),
            Waits::Unknown => None,
        }
    }

    /// The migration was rolled back for a lock for the `times`-th time and waits for its next
    /// try; it is tried for `at_most` in all. Answers who held the lock, when that was seen.
    pub(crate) fn rolled_back(&self, times: u32, at_most: Duration) -> Option<String> {
        let Waits::InSession(watched) = &self.0 else {
            return None;
        };
        let mut seen = watched.seen.lock();
        seen.next_try = Some((times, at_most));
        seen.holder.clone()
    }

    /// The migration is tried again now: nothing seen before counts any more.
    pub(crate) fn tried_again(&self) {
        if let Waits::InSession(watched) = &self.0 {
            *watched.seen.lock() = Seen::default();
        }
    }
}

impl Seen {
    fn note(&mut self, found: Option<Doing>) {
        if let Some(Doing::Waits(holders)) = &found {
            self.holder = described(holders).or(self.holder.take());
        }
        self.last = found;
    }

    fn clause(&self) -> Option<String> {
        if let Some((times, at_most)) = self.next_try {
            let held = match &self.holder {
                Some(holder) => format!("held by {holder}"),
                None => "another session holds".to_string(),
            };
            let times = match times {
                1 => "once".to_string(),
                times => format!("{times} times"),
            };
            return Some(format!(
                "waiting for a lock {held} (rolled back {times} for it so far, and tried again for {} at most)",
                format_migration_duration(at_most)
            ));
        }
        self.last.as_ref().map(|doing| match doing {
            Doing::Runs => "running, not waiting for a lock".to_string(),
            Doing::Waits(holders) => waiting_clause(holders),
        })
    }
}

/// What the session `pid` does now; none when there is no such session.
async fn look_at(pool: &PgPool, pid: i32) -> Result<Option<Doing>, sqlx::Error> {
    let rows = sqlx::query(LOOK).bind(pid).fetch_all(pool).await?;
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    if !first.try_get::<bool, _>("waitsForLock")? {
        return Ok(Some(Doing::Runs));
    }
    let mut holders = Vec::new();
    for row in &rows {
        let pid: Option<i32> = row.try_get("pid")?;
        let Some(pid) = pid else {
            continue;
        };
        let open_for: Option<i64> = row.try_get("openFor")?;
        holders.push(LockHolder {
            pid,
            application: row.try_get("application")?,
            state: row.try_get("state")?,
            open_for: open_for
                .and_then(|seconds| u64::try_from(seconds).ok())
                .map(Duration::from_secs),
        });
    }
    Ok(Some(Doing::Waits(holders)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn psql() -> LockHolder {
        LockHolder {
            pid: 4321,
            application: Some("psql".to_string()),
            state: Some("idle in transaction".to_string()),
            open_for: Some(Duration::from_secs(720)),
        }
    }

    #[test]
    fn who_holds_the_lock_is_said_as_far_as_postgresql_tells() {
        let clause = "waiting for a lock held by pid 4321 (\"psql\", idle in transaction, in a transaction open 12m00s)";
        assert_eq!(waiting_clause(&[psql()]), clause);
        let nameless = LockHolder {
            pid: 7,
            ..LockHolder::default()
        };
        assert_eq!(
            waiting_clause(&[psql(), nameless.clone()]),
            format!("{clause} and 1 other session")
        );
        assert_eq!(
            waiting_clause(&[psql(), nameless.clone(), nameless.clone()]),
            format!("{clause} and 2 other sessions")
        );
        // A role that may not see the sessions of others learns their number only.
        assert_eq!(
            waiting_clause(&[nameless]),
            "waiting for a lock held by pid 7"
        );
        assert_eq!(
            waiting_clause(&[LockHolder::default()]),
            "waiting for a lock held by a prepared transaction, which pg_prepared_xacts lists"
        );
        assert_eq!(waiting_clause(&[]), "waiting for a lock");
    }

    /// Any program names its session as it likes: the line stays one line, and short.
    #[test]
    fn a_name_of_another_program_does_not_break_the_line() {
        let named = |name: &str| LockHolder {
            pid: 7,
            application: Some(name.to_string()),
            ..LockHolder::default()
        };
        assert_eq!(
            named("re\"port\n2026\u{1b}[31m").to_string(),
            "pid 7 (\"report2026[31m\")"
        );
        assert_eq!(named(" \n ").to_string(), "pid 7");
        let long = "é".repeat(61);
        assert_eq!(
            named(&long).to_string(),
            format!("pid 7 (\"{}...\")", "é".repeat(60))
        );
    }

    #[test]
    fn a_migration_between_two_tries_says_who_held_the_lock_at_the_last() {
        let ten_minutes = Duration::from_secs(600);
        let mut seen = Seen::default();
        assert_eq!(seen.clause(), None);
        seen.note(Some(Doing::Runs));
        assert_eq!(
            seen.clause().as_deref(),
            Some("running, not waiting for a lock")
        );
        seen.next_try = Some((1, ten_minutes));
        assert_eq!(
            seen.clause().as_deref(),
            Some("waiting for a lock another session holds (rolled back once for it so far, and tried again for 10m00s at most)")
        );

        seen.note(Some(Doing::Waits(vec![psql()])));
        // It is idle between two tries, and a look may fail: who held the lock is still known.
        seen.note(Some(Doing::Runs));
        seen.note(Some(Doing::Waits(Vec::new())));
        seen.note(None);
        seen.next_try = Some((12, ten_minutes));
        assert_eq!(
            seen.clause().as_deref(),
            Some("waiting for a lock held by pid 4321 (\"psql\", idle in transaction, in a transaction open 12m00s) (rolled back 12 times for it so far, and tried again for 10m00s at most)")
        );
        seen.next_try = None;
        assert_eq!(seen.clause(), None);
    }

    #[test]
    fn statements_that_give_a_lock_up_say_after_how_long() {
        let waits = LockWaits(Waits::AtMost(Duration::from_secs(3)));
        assert_eq!(
            waits.clause().as_deref(),
            Some("not held up by a lock: none of its statements waits more than 3s for one")
        );
        assert_eq!(waits.rolled_back(1, Duration::ZERO), None);
        waits.tried_again();
        assert_eq!(LockWaits::unknown().clause(), None);
    }
}
