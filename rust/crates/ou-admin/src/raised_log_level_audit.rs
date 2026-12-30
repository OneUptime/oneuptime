//! THE AUDIT TRAIL OF RAISED LOG LEVELS (#12835, Node's `RaisedLogLevelAudit`).
//!
//! A raise turns on lines `config.example.env` calls sensitive, so who raised which
//! service's level, to what, and when it went back are recorded where master admins read
//! what was done to this install - OneUptime Health > Instance Logs
//! ([`crate::instance_health_log`]), on every edition - and in the server's log, as an
//! operator notice, as a master admin's other actions are.
//!
//! One entry for each: the raise, with when it goes back ([`raised`]); a raise a master
//! admin ended early ([`ended`]); and a raise that ran out ([`ran_out`]), written once
//! whichever processes saw it go: by the one that claims it first in Valkey
//! (`DynamicLogLevelController::claim_going_back`). Entries are only added, never
//! changed.

use chrono::{DateTime, Utc};
use ou_runtime::log_level::RaisedLogLevel;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::health_catalogue::catalogue;
use crate::instance_health_log::{self, InstanceHealthLogEntry};

/// The entry of a raise a master admin made (`recordRaised`): who raised which service's
/// level, to what, and until when.
pub fn raised(raise: &RaisedLogLevel) -> InstanceHealthLogEntry {
    let mut values = values_of(raise);
    values.insert(
        "who".to_string(),
        instance_health_log::who(raise.raised_by_user_id.as_deref()),
    );
    entry("LogLevelRaised", "raised", values, metadata_of(raise), None)
}

/// The entry of a raise `ended_by_user_id` ended before its time, at `ended_at`
/// (`recordEnded`).
pub fn ended(
    raise: &RaisedLogLevel,
    ended_by_user_id: Option<&str>,
    ended_at: DateTime<Utc>,
) -> InstanceHealthLogEntry {
    let ended_by_user_id = ended_by_user_id.filter(|id| !id.is_empty());
    let mut values = values_of(raise);
    values.insert(
        "who".to_string(),
        instance_health_log::who(ended_by_user_id),
    );
    let mut metadata = metadata_of(raise);
    metadata["endedByUserId"] = ended_by_user_id.map_or(Value::Null, |id| json!(id));
    entry(
        "LogLevelRaiseEnded",
        "ended",
        values,
        metadata,
        Some(ended_at),
    )
}

/// The entry of a raise whose time ran out (`recordRanOut`): over at its end.
pub fn ran_out(raise: &RaisedLogLevel) -> InstanceHealthLogEntry {
    let until = DateTime::parse_from_rfc3339(raise.until.trim())
        .ok()
        .map(|until| until.with_timezone(&Utc));
    entry(
        "LogLevelRaiseRanOut",
        "ranOut",
        values_of(raise),
        metadata_of(raise),
        until,
    )
}

/// Says `entry` in the server's log as an operator notice, then adds it to Instance Logs
/// (Node's `record`): the server's log says it even when PostgreSQL cannot take it.
///
/// # Errors
///
/// Why it is not in Instance Logs: no PostgreSQL to keep it, or PostgreSQL refused it.
pub async fn record(pool: Option<&PgPool>, entry: &InstanceHealthLogEntry) -> Result<(), String> {
    let message = entry.message();
    tracing::info!(operator_notice = true, "{message}");
    match pool {
        Some(pool) => entry.write(pool).await.map_err(|error| error.to_string()),
        None => Err("this server is not connected to PostgreSQL".to_string()),
    }
}

fn entry(
    event_type: &'static str,
    words: &str,
    values: Map<String, Value>,
    metadata: Value,
    completed_at: Option<DateTime<Utc>>,
) -> InstanceHealthLogEntry {
    InstanceHealthLogEntry {
        event_type,
        status: "Succeeded",
        template: catalogue()
            .word(&format!("raisedLogLevelAudit.{words}"))
            .to_string(),
        values,
        metadata,
        completed_at,
    }
}

/// The raise's values in the entries' words (`valuesOf`): its service, as each language
/// says it (`RAISED_LOG_LEVEL_AUDIT_SERVICES`), its level and its end. A service this
/// version does not name is said by the name it was stored under.
fn values_of(raise: &RaisedLogLevel) -> Map<String, Value> {
    let named = catalogue().word(&format!("raisedLogLevelAuditServices.{}", raise.service));
    let service = if named.is_empty() {
        json!(format!("the {}", raise.service_name()))
    } else {
        instance_health_log::term(named, true)
    };
    let mut values = Map::new();
    values.insert("service".to_string(), service);
    values.insert("level".to_string(), json!(raise.level));
    values.insert("until".to_string(), json!(raise.until));
    values
}

/// What the entry is about (`metadataOf`): the raise, as it was kept.
fn metadata_of(raise: &RaisedLogLevel) -> Value {
    json!({
        "service": raise.service,
        "level": raise.level,
        "raisedAt": raise.raised_at,
        "until": raise.until,
        "raisedByUserId": raise.raised_by_user_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raise_of(service: &str, raised_by_user_id: Option<&str>) -> RaisedLogLevel {
        RaisedLogLevel {
            service: service.to_string(),
            level: "DEBUG".to_string(),
            raised_at: "2026-12-04T10:00:00.000Z".to_string(),
            until: "2026-12-04T10:15:00.000Z".to_string(),
            raised_by_user_id: raised_by_user_id.map(str::to_string),
        }
    }

    // What Node's RaisedLogLevelAudit wrote, word for word
    // (`Common/Tests/Server/Utils/RaisedLogLevelAudit.test.ts`).
    #[test]
    fn a_raise_is_recorded_as_node_recorded_it() {
        let entry = raised(&raise_of("worker", Some("admin-1")));
        assert_eq!(entry.event_type, "LogLevelRaised");
        assert_eq!(entry.status, "Succeeded");
        assert_eq!(
            entry.message(),
            "Master admin admin-1 raised the log level of the worker to DEBUG until 2026-12-04T10:15:00.000Z. It goes back to LOG_LEVEL by itself then."
        );
        assert_eq!(
            entry.template,
            "{{who}} raised the log level of {{service}} to {{level}} until {{until}}. It goes back to LOG_LEVEL by itself then."
        );
        assert_eq!(
            Value::Object(entry.values.clone()),
            json!({
                "service": { "translatableTerm": "the worker", "inSentence": true },
                "level": "DEBUG",
                "until": "2026-12-04T10:15:00.000Z",
                "who": { "template": "Master admin {{userId}}", "values": { "userId": "admin-1" } },
            })
        );
        assert_eq!(
            entry.metadata,
            json!({
                "service": "worker",
                "level": "DEBUG",
                "raisedAt": "2026-12-04T10:00:00.000Z",
                "until": "2026-12-04T10:15:00.000Z",
                "raisedByUserId": "admin-1",
            })
        );
        assert_eq!(entry.completed_at, None);
    }

    #[test]
    fn a_raise_ended_early_says_by_whom() {
        let at = Utc::now();
        let entry = ended(&raise_of("worker", Some("admin-1")), Some("admin-2"), at);
        assert_eq!(entry.event_type, "LogLevelRaiseEnded");
        assert_eq!(
            entry.message(),
            "Master admin admin-2 ended the raise of the log level of the worker to DEBUG before 2026-12-04T10:15:00.000Z: back to LOG_LEVEL."
        );
        assert_eq!(entry.metadata["endedByUserId"], "admin-2");
        assert_eq!(entry.metadata["raisedByUserId"], "admin-1");
        assert_eq!(entry.completed_at, Some(at));
        let unnamed = ended(&raise_of("worker", None), None, at);
        assert_eq!(unnamed.metadata["endedByUserId"], Value::Null);
        assert!(unnamed
            .message()
            .starts_with("A master admin ended the raise"));
    }

    #[test]
    fn a_raise_that_ran_out_is_over_at_its_end() {
        let entry = ran_out(&raise_of("worker", Some("admin-1")));
        assert_eq!(entry.event_type, "LogLevelRaiseRanOut");
        assert_eq!(
            entry.message(),
            "The raise of the log level of the worker to DEBUG ran out at 2026-12-04T10:15:00.000Z: back to LOG_LEVEL."
        );
        assert!(entry.values.get("who").is_none());
        assert_eq!(
            entry.completed_at.map(|at| at.to_rfc3339()),
            Some("2026-12-04T10:15:00+00:00".to_string())
        );
    }

    // Each service as Node's English words it: the global Runner in a sentence is the
    // global runner (`toSentenceTerm`).
    #[test]
    fn every_service_is_named_as_node_names_it() {
        for (service, name, term) in [
            ("app", "the app", "the app"),
            ("worker", "the worker", "the worker"),
            (
                "telemetry-writer",
                "the telemetry writer",
                "the telemetry writer",
            ),
            ("probe", "the global probes", "the global probes"),
            ("runner", "the global runner", "the global Runner"),
        ] {
            let entry = raised(&raise_of(service, None));
            assert_eq!(
                entry.message(),
                format!("A master admin raised the log level of {name} to DEBUG until 2026-12-04T10:15:00.000Z. It goes back to LOG_LEVEL by itself then."),
            );
            assert_eq!(
                entry.values["service"],
                json!({ "translatableTerm": term, "inSentence": true })
            );
        }
        // A service this version does not name, by the name it was stored under.
        let entry = ran_out(&raise_of("indexer", None));
        assert_eq!(entry.values["service"], "the indexer");
        assert!(entry
            .message()
            .starts_with("The raise of the log level of the indexer"));
    }
}
