//! What a migration is doing, said for the operator
//! (`MigrationProgressLog`, `Server/Utils/Database/MigrationProgressLog.ts`):
//!
//! ```text
//! Applying schema migration AddFooIndex1809230000000 (3 of 12).
//! Still applying schema migration AddFooIndex1809230000000 (3 of 12), 4m30s so far: waiting for a lock held by pid 4321 ("psql", idle in transaction, in a transaction open 12m00s).
//! Applied schema migration AddFooIndex1809230000000 (3 of 12) in 4m42s.
//! ```
//!
//! One line when it starts, one when it is done, and one every 30 seconds
//! while it runs longer. An upgrade that applies a long migration answers
//! nothing meanwhile; an operator who cannot tell busy from hung restarts
//! it, which rolls the migration back. `npm run doctor` finds a migration in
//! progress in these lines (`Scripts/Install/MigrationProgress.js`), so their
//! words are kept in step with it. Nothing more is said while none is
//! pending, and one that fails says nothing more here: its runner says why.
//!
//! The line every 30 seconds says whether the migration waits for a lock, and
//! for whose (`migration_lock_wait`); it leaves that out when it cannot be
//! told. `/status/ready` names the migration too (`migration_status`).

use std::time::Duration;

use chrono::Utc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::migration_lock_wait::LockWaits;
use crate::migration_status::{applies, Noted, RunningMigration};

/// How often a migration that runs long says it still runs
/// (`MIGRATION_HEARTBEAT_INTERVAL_MS`).
pub const MIGRATION_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

/// What a schema migration is called in its lines (`MigrationKind.Schema`).
pub const SCHEMA_MIGRATION: &str = "schema migration";

/// What a data migration is called in its lines (`MigrationKind.Data`).
pub const DATA_MIGRATION: &str = "data migration";

/// What a startup migration is called in its lines (`MigrationKind.Startup`).
pub const STARTUP_MIGRATION: &str = "startup migration";

/// How long a migration took, as the Node release's progress lines say it
/// (`formatMigrationDuration`): `47ms`, `21s`, `3m05s`, `1h02m`.
pub fn format_migration_duration(duration: Duration) -> String {
    let millis = duration.as_secs_f64() * 1000.0;
    if millis < 1000.0 {
        return format!("{}ms", millis.round());
    }
    let seconds = (millis / 1000.0).round() as u64;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m{:02}s", seconds % 60);
    }
    format!("{}h{:02}m", minutes / 60, minutes % 60)
}

/// `" (3 of 12)"`: a migration's place among those of its run (`placeOf`).
pub fn place_of(index: usize, total: usize) -> String {
    if index == 0 {
        return String::new();
    }
    if total == 0 {
        return format!(" ({index})");
    }
    format!(" ({index} of {total})")
}

/// The line a migration starts with.
pub fn applying_line(kind: &str, name: &str, place: &str) -> String {
    format!("Applying {kind} {name}{place}.")
}

/// The line a migration that runs long says every
/// [`MIGRATION_HEARTBEAT_INTERVAL`], with whether it waits for a lock
/// (`waits`) where that can be told.
pub fn still_applying_line(
    kind: &str,
    name: &str,
    place: &str,
    so_far: Duration,
    waits: Option<&str>,
) -> String {
    let so_far = format_migration_duration(so_far);
    match waits {
        Some(waits) => format!("Still applying {kind} {name}{place}, {so_far} so far: {waits}."),
        None => format!("Still applying {kind} {name}{place}, {so_far} so far."),
    }
}

/// The line a migration ends with.
pub fn applied_line(kind: &str, name: &str, place: &str, took: Duration) -> String {
    format!(
        "Applied {kind} {name}{place} in {}.",
        format_migration_duration(took)
    )
}

fn say(line: &str) {
    tracing::info!(operator_notice = true, "{line}");
}

/// One migration, from its first line to its last (`track`): its heartbeat
/// stops when it is done, and when it is dropped unfinished. Until then it is
/// the one this process applies ([`crate::migration_status`]).
#[derive(Debug)]
pub struct MigrationProgress {
    kind: &'static str,
    name: String,
    place: String,
    started: Instant,
    tasks: [JoinHandle<()>; 2],
    _applies: Noted<RunningMigration>,
}

impl MigrationProgress {
    /// Says that the `index`-th of `total` migrations of a run, `name`,
    /// starts, and that it still runs every `interval` until it is done, with
    /// how it `waits` for locks.
    pub fn start(
        kind: &'static str,
        name: &str,
        index: usize,
        total: usize,
        waits: &LockWaits,
        interval: Duration,
    ) -> Self {
        let place = place_of(index, total);
        say(&applying_line(kind, name, &place));
        let started = Instant::now();
        let applies = applies(RunningMigration {
            kind,
            name: name.to_string(),
            place: place.clone(),
            since: Utc::now(),
        });
        let heartbeat = {
            let name = name.to_string();
            let place = place.clone();
            let waits = waits.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(interval).await;
                    let so_far = started.elapsed();
                    let waits = waits.clause();
                    say(&still_applying_line(
                        kind,
                        &name,
                        &place,
                        so_far,
                        waits.as_deref(),
                    ));
                }
            })
        };
        let watch = {
            let waits = waits.clone();
            tokio::spawn(async move { waits.watch().await })
        };
        Self {
            kind,
            name: name.to_string(),
            place,
            started,
            tasks: [heartbeat, watch],
            _applies: applies,
        }
    }

    /// Says that it is done, and how long it took.
    pub fn finished(self) {
        self.stop();
        say(&applied_line(
            self.kind,
            &self.name,
            &self.place,
            self.started.elapsed(),
        ));
    }

    fn stop(&self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Drop for MigrationProgress {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migration_status::running_migration;
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::fmt::MakeWriter;

    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Lines {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if let Ok(mut held) = self.0.lock() {
                held.extend_from_slice(bytes);
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Lines {
        type Writer = Lines;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    impl Lines {
        fn said(&self) -> Vec<String> {
            let held = self.0.lock().map(|held| held.clone()).unwrap_or_default();
            String::from_utf8_lossy(&held)
                .lines()
                .map(str::to_string)
                .collect()
        }
    }

    /// The lines `npm run doctor` reads (`MigrationProgress.js`'s
    /// `/\b(Applying|Still applying|Applied) (schema|data|startup) migration
    /// ([A-Za-z0-9_$-]+)( \(\d+(?: of \d+)?\))?/`), word for word.
    #[test]
    fn its_lines_are_the_ones_the_doctor_reads() {
        assert_eq!(place_of(3, 12), " (3 of 12)");
        assert_eq!(place_of(3, 0), " (3)");
        assert_eq!(place_of(0, 12), "");
        assert_eq!(
            applying_line(SCHEMA_MIGRATION, "AddFooIndex1809230000000", " (3 of 12)"),
            "Applying schema migration AddFooIndex1809230000000 (3 of 12)."
        );
        assert_eq!(
            still_applying_line(
                SCHEMA_MIGRATION,
                "AddFooIndex1809230000000",
                " (3 of 12)",
                Duration::from_secs(270),
                None
            ),
            "Still applying schema migration AddFooIndex1809230000000 (3 of 12), 4m30s so far."
        );
        assert_eq!(
            still_applying_line(
                DATA_MIGRATION,
                "AddDefaultThings",
                "",
                Duration::from_secs(60),
                Some("running, not waiting for a lock")
            ),
            "Still applying data migration AddDefaultThings, 1m00s so far: running, not waiting for a lock."
        );
        assert_eq!(
            applied_line(
                SCHEMA_MIGRATION,
                "AddFooIndex1809230000000",
                " (3 of 12)",
                Duration::from_secs(282)
            ),
            "Applied schema migration AddFooIndex1809230000000 (3 of 12) in 4m42s."
        );
        assert_eq!(
            format_migration_duration(Duration::from_micros(47_400)),
            "47ms"
        );
        assert_eq!(
            format_migration_duration(Duration::from_millis(999)),
            "999ms"
        );
        assert_eq!(
            format_migration_duration(Duration::from_millis(21_400)),
            "21s"
        );
        assert_eq!(format_migration_duration(Duration::from_secs(185)), "3m05s");
        assert_eq!(
            format_migration_duration(Duration::from_secs(3_720)),
            "1h02m"
        );
    }

    /// A migration says when it starts, that it still runs while it runs
    /// long, and when it is done; one dropped unfinished says nothing more.
    #[tokio::test(start_paused = true)]
    async fn a_long_migration_says_it_still_runs_until_it_is_done() {
        let lines = Lines::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(lines.clone())
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .with_level(false)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let progress = MigrationProgress::start(
            SCHEMA_MIGRATION,
            "AddFooIndex1809230000000",
            3,
            12,
            &LockWaits::unknown(),
            MIGRATION_HEARTBEAT_INTERVAL,
        );
        tokio::time::sleep(Duration::from_secs(65)).await;
        assert_eq!(
            running_migration().map(|running| (running.kind, running.name, running.place)),
            Some((
                SCHEMA_MIGRATION,
                "AddFooIndex1809230000000".to_string(),
                " (3 of 12)".to_string()
            ))
        );
        progress.finished();
        assert_eq!(running_migration(), None);
        let failing = MigrationProgress::start(
            SCHEMA_MIGRATION,
            "Fails1",
            4,
            12,
            &LockWaits::unknown(),
            MIGRATION_HEARTBEAT_INTERVAL,
        );
        drop(failing);
        assert_eq!(running_migration(), None);
        tokio::time::sleep(Duration::from_secs(95)).await;

        let said: Vec<String> = lines
            .said()
            .into_iter()
            .map(|line| line.replace(" operator_notice=true", ""))
            .collect();
        assert_eq!(said.len(), 5, "{said:?}");
        assert!(said[0].ends_with("Applying schema migration AddFooIndex1809230000000 (3 of 12)."));
        assert!(said[1].contains(
            "Still applying schema migration AddFooIndex1809230000000 (3 of 12), 30s so far."
        ));
        assert!(said[2].contains(
            "Still applying schema migration AddFooIndex1809230000000 (3 of 12), 1m00s so far."
        ));
        assert!(said[3]
            .contains("Applied schema migration AddFooIndex1809230000000 (3 of 12) in 1m05s."));
        assert!(said[4].contains("Applying schema migration Fails1 (4 of 12)."));
    }
}
