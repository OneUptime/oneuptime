//! The migration that this process applies, and those that it waits for while another process
//! applies them: what `/status/ready` says of a server that is not ready yet.

use chrono::{DateTime, Utc};
use parking_lot::{const_mutex, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};

/// A migration that this process applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningMigration {
    /// `schema migration`, `data migration` or `startup migration`.
    pub kind: &'static str,
    /// Its name.
    pub name: String,
    /// Its place among those of its run: ` (3 of 12)`.
    pub place: String,
    /// When it began.
    pub since: DateTime<Utc>,
}

/// The schema that this process waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwaitedMigrations {
    /// What it waits for: `2 schema migrations to be applied`.
    pub what: String,
    /// Which those are, or why that is not told. Anybody may read it.
    pub details: String,
    /// How many migrations are missing, and the names that are known of them, in their order.
    pub pending: Option<(usize, Vec<String>)>,
    /// When the wait began.
    pub since: DateTime<Utc>,
}

/// The newest last. Two runs of one process may overlap.
type List<T> = Mutex<Vec<(u64, T)>>;

static RUNNING: List<RunningMigration> = const_mutex(Vec::new());
static AWAITED: List<AwaitedMigrations> = const_mutex(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(0);

/// The migration that this process applies now, the one begun last.
pub fn running_migration() -> Option<RunningMigration> {
    newest(&RUNNING)
}

/// The migrations that this process waits for now.
pub fn awaited_migrations() -> Option<AwaitedMigrations> {
    newest(&AWAITED)
}

fn newest<T: Clone>(list: &List<T>) -> Option<T> {
    list.lock().last().map(|(_, noted)| noted.clone())
}

/// This process applies `migration` until the answer is dropped.
pub(crate) fn applies(migration: RunningMigration) -> Noted<RunningMigration> {
    Noted::new(&RUNNING, migration)
}

/// A wait for the migrations that another process applies, from now until this is dropped.
#[derive(Debug)]
pub struct MigrationWait {
    since: DateTime<Utc>,
    awaited: Option<Noted<AwaitedMigrations>>,
}

impl MigrationWait {
    /// The wait begins.
    pub fn begin() -> Self {
        Self {
            since: Utc::now(),
            awaited: None,
        }
    }

    /// What it waits for now, in the words of [`AwaitedMigrations`].
    pub fn note(&mut self, what: String, details: String, pending: Option<(usize, Vec<String>)>) {
        let awaited = AwaitedMigrations {
            what,
            details,
            pending,
            since: self.since,
        };
        match &self.awaited {
            Some(noted) => noted.change(awaited),
            None => self.awaited = Some(Noted::new(&AWAITED, awaited)),
        }
    }
}

/// Something that is so until this is dropped.
#[derive(Debug)]
pub(crate) struct Noted<T: 'static> {
    list: &'static List<T>,
    id: u64,
}

impl<T: 'static> Noted<T> {
    fn new(list: &'static List<T>, noted: T) -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        list.lock().push((id, noted));
        Self { list, id }
    }

    /// It is `noted` now.
    fn change(&self, noted: T) {
        if let Some(entry) = self.list.lock().iter_mut().find(|(id, _)| *id == self.id) {
            entry.1 = noted;
        }
    }
}

impl<T: 'static> Drop for Noted<T> {
    fn drop(&mut self) {
        self.list.lock().retain(|(id, _)| *id != self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_noted_holds_until_it_is_dropped_and_the_newest_is_told() {
        static LIST: List<&str> = const_mutex(Vec::new());
        assert_eq!(newest(&LIST), None);
        let first = Noted::new(&LIST, "first");
        let second = Noted::new(&LIST, "second");
        assert_eq!(newest(&LIST), Some("second"));
        second.change("changed");
        assert_eq!(newest(&LIST), Some("changed"));
        drop(second);
        assert_eq!(newest(&LIST), Some("first"));
        drop(first);
        assert_eq!(newest(&LIST), None);
    }

    #[test]
    fn a_wait_says_what_it_waits_for_now_and_when_it_began() {
        let mut wait = MigrationWait::begin();
        assert_eq!(awaited_migrations(), None);
        let names = vec!["AddFoo1".to_string()];
        wait.note(
            "a schema".to_string(),
            "it is not there".to_string(),
            Some((1, names)),
        );
        let first = awaited_migrations().map(|awaited| (awaited.what, awaited.since));
        assert_eq!(first, Some(("a schema".to_string(), wait.since)));
        wait.note("another".to_string(), "it is there".to_string(), None);
        let now = awaited_migrations().map(|awaited| (awaited.what, awaited.pending));
        assert_eq!(now, Some(("another".to_string(), None)));
        drop(wait);
        assert_eq!(awaited_migrations(), None);
    }
}
