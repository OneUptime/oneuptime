//! What `/status/ready` says of a server whose start applies the database migrations, or waits for
//! those that another process applies: which they are, and since when.

use crate::boot::Boot;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::migration_progress::format_migration_duration;
use ou_db_pg::migration_status::{
    awaited_migrations, running_migration, AwaitedMigrations, RunningMigration,
};
use ou_runtime::NotReadyAnswerFn;
use serde_json::{json, Value};
use std::sync::Arc;

/// How many of the migrations waited for the answer names.
const NAMED: usize = 20;

/// `/status/ready`'s answer while the server's start migrates or waits for migrations; none while
/// it does something else, and none once it is over.
pub fn not_ready_answer(boot: &Boot) -> NotReadyAnswerFn {
    let boot = boot.clone();
    Arc::new(move || {
        boot.waiting_for()?;
        let now = Utc::now();
        running_migration()
            .map(|running| applies(&running, now))
            .or_else(|| awaited_migrations().map(|awaited| waits(&awaited, now)))
    })
}

fn applies(running: &RunningMigration, now: DateTime<Utc>) -> Value {
    let RunningMigration {
        kind,
        name,
        place,
        since,
    } = running;
    let so_far = so_far(*since, now);
    json!({
        "error": format!("Applying {kind} {name}{place}, {so_far} so far. The app is ready once its migrations are done: restarting it rolls this one back, and the next start runs it again."),
        "waitingFor": null,
        "phase": "migrating",
        "migration": name,
        "since": written(*since),
    })
}

fn waits(awaited: &AwaitedMigrations, now: DateTime<Utc>) -> Value {
    let AwaitedMigrations {
        what,
        details,
        pending,
        since,
    } = awaited;
    let so_far = so_far(*since, now);
    let mut answer = json!({
        "error": format!("Waiting for {what}, {so_far} so far: {details}. This process does not apply the schema migrations itself (RUN_DATABASE_MIGRATIONS_ON_BOOT=false): in the Helm chart the migrate Job does, and its log says how they go."),
        "waitingFor": null,
        "phase": "waitingForMigrations",
        "pending": pending.as_ref().map(|(_, names)| &names[..names.len().min(NAMED)]),
        "since": written(*since),
    });
    if let Some((count, _)) = pending {
        answer["pendingCount"] = json!(count);
    }
    answer
}

fn so_far(since: DateTime<Utc>, now: DateTime<Utc>) -> String {
    format_migration_duration((now - since).to_std().unwrap_or_default())
}

fn written(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    #[test]
    fn a_running_migration_is_named_with_its_place_and_since_when() {
        let since = DateTime::UNIX_EPOCH;
        let running = RunningMigration {
            kind: "schema migration",
            name: "AddFooIndex1809230000000".to_string(),
            place: " (3 of 12)".to_string(),
            since,
        };
        assert_eq!(
            applies(&running, since + TimeDelta::seconds(270)),
            json!({
                "error": "Applying schema migration AddFooIndex1809230000000 (3 of 12), 4m30s so far. The app is ready once its migrations are done: restarting it rolls this one back, and the next start runs it again.",
                "waitingFor": null,
                "phase": "migrating",
                "migration": "AddFooIndex1809230000000",
                "since": "1970-01-01T00:00:00.000Z",
            })
        );
    }

    #[test]
    fn awaited_migrations_are_named_with_how_many_and_since_when() {
        let since = DateTime::UNIX_EPOCH;
        let names: Vec<String> = (1..=25).map(|number| format!("AddFoo{number}")).collect();
        let awaited = AwaitedMigrations {
            what: "25 schema migrations to be applied".to_string(),
            details: "AddFoo1 (and 24 more)".to_string(),
            pending: Some((25, names.clone())),
            since,
        };
        let why = "This process does not apply the schema migrations itself (RUN_DATABASE_MIGRATIONS_ON_BOOT=false): in the Helm chart the migrate Job does, and its log says how they go.";
        assert_eq!(
            waits(&awaited, since + TimeDelta::seconds(60)),
            json!({
                "error": format!("Waiting for 25 schema migrations to be applied, 1m00s so far: AddFoo1 (and 24 more). {why}"),
                "waitingFor": null,
                "phase": "waitingForMigrations",
                "pending": names[..20],
                "pendingCount": 25,
                "since": "1970-01-01T00:00:00.000Z",
            })
        );
        // A clock that was put back is no reason to say nothing.
        let unread = AwaitedMigrations {
            what: "the database schema".to_string(),
            details: "it could not be read".to_string(),
            pending: None,
            since,
        };
        assert_eq!(
            waits(&unread, since - TimeDelta::seconds(60)),
            json!({
                "error": format!("Waiting for the database schema, 0ms so far: it could not be read. {why}"),
                "waitingFor": null,
                "phase": "waitingForMigrations",
                "pending": null,
                "since": "1970-01-01T00:00:00.000Z",
            })
        );
    }
}
