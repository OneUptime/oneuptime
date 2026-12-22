//! How long OneUptime keeps a telemetry store's records, by plain code (Node's
//! `Server/Utils/DataSecurity/StoreTelemetryRetention.ts`, #10375, at `9d77202ce4e`).
//!
//! A store of a service's logs, traces, exceptions, metrics or AI conversations - or a RUM
//! application's session replays - is kept in OneUptime, for the retention set for it: the
//! service's own, else the project's (Settings > Telemetry), each by kind of record where some
//! are kept longer, as ingest stamps them (`resolveTelemetryRetentionInDays`); a replay's from
//! its application, clamped as replays are (`resolveSessionReplayRetentionInDays`). So the
//! record of processing never asks OneUptime AI for a telemetry store's retention: it is read
//! here, when the record is, and a change in Settings shows at once.

use super::compliance_facts::signal;
use super::kinds::{kind, telemetry_store_key_owner};
use ou_database_agent::js::is_js_uuid;
use ou_telemetry::{resolve_telemetry_retention_days, TelemetryPillar};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How long a telemetry store's records are kept (`TelemetryStoreRetention`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryStoreRetention {
    /// What the retention is kept by ([`signal`]).
    pub signal: &'static str,
    /// What most of its records are kept for.
    pub days: i64,
    /// The longest a kind of its records is kept, when some are kept longer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_days: Option<i64>,
}

/// `getTelemetryRetentionSignal`: what retention each telemetry kind of store is kept by.
pub fn telemetry_retention_signal(store_kind: Option<&str>) -> Option<&'static str> {
    match store_kind? {
        kind::TELEMETRY_LOGS => Some(signal::LOGS),
        // Exceptions and AI conversations are spans: the traces' retention keeps them.
        kind::TELEMETRY_TRACES | kind::TELEMETRY_EXCEPTIONS | kind::TELEMETRY_AI_CONVERSATIONS => {
            Some(signal::TRACES)
        }
        kind::TELEMETRY_METRICS => Some(signal::METRICS),
        kind::TELEMETRY_SESSION_REPLAYS => Some(signal::SESSION_REPLAYS),
        _ => None,
    }
}

/// The kinds of record a pillar keeps for a time of their own (`bucketsOf`): `None` for what
/// most are kept for, then each log severity (`LogSeverity`'s order) or span status.
fn buckets_of(pillar: TelemetryPillar) -> &'static [Option<&'static str>] {
    match pillar {
        TelemetryPillar::Logs => &[
            None,
            Some("Unspecified"),
            Some("Information"),
            Some("Warning"),
            Some("Error"),
            Some("Trace"),
            Some("Debug"),
            Some("Fatal"),
        ],
        TelemetryPillar::Traces => &[None, Some("Unset"), Some("Ok"), Some("Error")],
        _ => &[None],
    }
}

/// What a project sets of its telemetry's retention.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectRetention {
    /// `telemetryRetentionConfig`.
    pub config: Option<Value>,
    /// `defaultTelemetryRetentionInDays`.
    pub default_days: Option<i64>,
}

/// What a service, or a RUM application, sets of its own.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OwnerRetention {
    /// `telemetryRetentionConfig`.
    pub config: Option<Value>,
    /// A service's `retainTelemetryDataForDays`.
    pub days: Option<i64>,
    /// A RUM application's `sessionReplayRetentionInDays`.
    pub session_replay_days: Option<i64>,
}

/// `DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS`.
const DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS: i64 = 7;
/// `SESSION_REPLAY_ALLOWED_RETENTION_DAYS`.
const SESSION_REPLAY_ALLOWED_RETENTION_DAYS: [i64; 5] = [1, 7, 14, 30, 90];

/// `pickPositive` of a retention config's `sessionReplay.default`.
fn session_replay_default(config: Option<&Value>) -> Option<f64> {
    config?
        .get("sessionReplay")?
        .get("default")?
        .as_f64()
        .filter(|days| *days > 0.0)
}

/// `resolveSessionReplayRetentionInDays`: the application's own retention, else its config's,
/// else the project's, else 7 - raised to the next a replay may be kept for
/// (`clampRetentionDays`), never past the longest.
fn session_replay_days(application: Option<&OwnerRetention>, project: &ProjectRetention) -> i64 {
    let requested = application
        .and_then(|application| application.session_replay_days)
        .filter(|days| *days > 0)
        .map(|days| days as f64)
        .or_else(|| session_replay_default(application.and_then(|app| app.config.as_ref())))
        .or_else(|| session_replay_default(project.config.as_ref()))
        .unwrap_or(DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS as f64);
    let largest =
        SESSION_REPLAY_ALLOWED_RETENTION_DAYS[SESSION_REPLAY_ALLOWED_RETENTION_DAYS.len() - 1];
    if requested >= largest as f64 {
        return largest;
    }
    SESSION_REPLAY_ALLOWED_RETENTION_DAYS
        .into_iter()
        .find(|allowed| requested <= *allowed as f64)
        .unwrap_or(DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS)
}

/// `resolveStoreTelemetryRetention`: a store's retention from its service's (or application's)
/// settings and the project's - what most of its records are kept for, and the longest any kind
/// of them is, both as ingest stamps them.
pub fn resolve_store_telemetry_retention(
    retention_signal: &'static str,
    project: &ProjectRetention,
    owner: Option<&OwnerRetention>,
    max_days: Option<i64>,
) -> TelemetryStoreRetention {
    let pillar = match retention_signal {
        signal::LOGS => TelemetryPillar::Logs,
        signal::TRACES => TelemetryPillar::Traces,
        signal::METRICS => TelemetryPillar::Metrics,
        _ => {
            return TelemetryStoreRetention {
                signal: retention_signal,
                days: session_replay_days(owner, project),
                max_days: None,
            }
        }
    };
    let kept_for: Vec<i64> = buckets_of(pillar)
        .iter()
        .map(|bucket| {
            resolve_telemetry_retention_days(
                pillar,
                *bucket,
                owner.and_then(|owner| owner.config.as_ref()),
                owner.and_then(|owner| owner.days),
                project.config.as_ref(),
                project.default_days,
                max_days,
            )
        })
        .collect();
    let days = kept_for.first().copied().unwrap_or_default();
    let longest = kept_for.iter().copied().max().unwrap_or(days);
    TelemetryStoreRetention {
        signal: retention_signal,
        days,
        max_days: (longest > days).then_some(longest),
    }
}

/// `getTelemetryRetentionText`: a telemetry store's retention as the record writes it, in the
/// English an auditor files it under - `15 days`, `15 days, some records up to 90 days`.
pub fn telemetry_retention_text(retention: &TelemetryStoreRetention) -> String {
    let days = |count: i64| format!("{count} {}", if count == 1 { "day" } else { "days" });
    match retention.max_days {
        Some(max_days) if max_days > retention.days => format!(
            "{}, some records up to {}",
            days(retention.days),
            days(max_days)
        ),
        _ => days(retention.days),
    }
}

/// A store whose retention is asked for (`TelemetryStoreRef`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelemetryStoreRef {
    /// Its id.
    pub id: String,
    /// Its kind.
    pub kind: Option<String>,
    /// The service it is the telemetry of.
    pub service_id: Option<String>,
    /// Its key, which names its service or RUM application.
    pub store_key: Option<String>,
}

/// The server's maximum (`TelemetryRetentionLimits.getServerLimits`): a whole number of days, 1
/// or more; none when it is unset or cannot be read, which Node logs and holds no cap for.
async fn server_max_days(pool: &PgPool) -> Option<i64> {
    let read: Result<Option<Option<i32>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "maxTelemetryRetentionInDays" FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await;
    match read {
        Ok(days) => days.flatten().map(i64::from).filter(|days| *days >= 1),
        Err(error) => {
            tracing::warn!("Failed to load server telemetry retention limits; falling back to no server cap: {error}");
            None
        }
    }
}

/// `resolveEffectiveTelemetryRetentionMaximum`: the project's own override when it has one (`0`
/// lifting the server's), else the server's.
fn effective_max_days(project_override: Option<i64>, server_max: Option<i64>) -> Option<i64> {
    match project_override.filter(|days| *days >= 0) {
        Some(days) => (days > 0).then_some(days),
        None => server_max,
    }
}

/// `StoreTelemetryRetention.readForStores`: the retention of each telemetry store of a project,
/// by the store's id in lower case - the project read once, and every service and RUM
/// application its stores belong to read together. A store that is no telemetry store is left
/// out.
pub async fn read_for_stores(
    pool: &PgPool,
    project_id: Uuid,
    stores: &[TelemetryStoreRef],
) -> Result<HashMap<String, TelemetryStoreRetention>, sqlx::Error> {
    let mut retention = HashMap::new();
    let telemetry: Vec<(&TelemetryStoreRef, &'static str, String)> = stores
        .iter()
        .filter_map(|store| {
            let retention_signal = telemetry_retention_signal(store.kind.as_deref())?;
            // A replay store's key names its RUM application; any other its service.
            let owner = store
                .service_id
                .clone()
                .filter(|id| !id.is_empty())
                .or_else(|| {
                    store
                        .store_key
                        .as_deref()
                        .and_then(telemetry_store_key_owner)
                        .map(str::to_string)
                })
                .unwrap_or_default()
                .to_lowercase();
            Some((store, retention_signal, owner))
        })
        .collect();
    if telemetry.is_empty() {
        return Ok(retention);
    }
    let project: Option<(Option<Value>, Option<i32>, Option<i32>)> = sqlx::query_as(
        r#"SELECT "telemetryRetentionConfig", "defaultTelemetryRetentionInDays",
                  "maxTelemetryRetentionInDays"
           FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let (config, default_days, max_override) = project.unwrap_or_default();
    let project = ProjectRetention {
        config: config.filter(|config| !config.is_null()),
        default_days: default_days.map(i64::from),
    };
    let max_days = effective_max_days(max_override.map(i64::from), server_max_days(pool).await);
    let owner_ids = |replays: bool| -> Vec<Uuid> {
        telemetry
            .iter()
            .filter(|(_, retention_signal, owner)| {
                is_js_uuid(owner) && (*retention_signal == signal::SESSION_REPLAYS) == replays
            })
            .filter_map(|(_, _, owner)| Uuid::parse_str(owner).ok())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect()
    };
    let (service_ids, application_ids) = (owner_ids(false), owner_ids(true));
    let mut owners: HashMap<String, OwnerRetention> = HashMap::new();
    if !service_ids.is_empty() {
        let rows: Vec<(Uuid, Option<Value>, Option<i32>)> = sqlx::query_as(
            r#"SELECT "_id", "telemetryRetentionConfig", "retainTelemetryDataForDays"
               FROM "Service"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&service_ids)
        .fetch_all(pool)
        .await?;
        for (id, config, days) in rows {
            owners.insert(
                id.to_string(),
                OwnerRetention {
                    config: config.filter(|config| !config.is_null()),
                    days: days.map(i64::from),
                    session_replay_days: None,
                },
            );
        }
    }
    let mut applications: HashMap<String, OwnerRetention> = HashMap::new();
    if !application_ids.is_empty() {
        let rows: Vec<(Uuid, Option<Value>, Option<i32>)> = sqlx::query_as(
            r#"SELECT "_id", "telemetryRetentionConfig", "sessionReplayRetentionInDays"
               FROM "RumApplication"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&application_ids)
        .fetch_all(pool)
        .await?;
        for (id, config, days) in rows {
            applications.insert(
                id.to_string(),
                OwnerRetention {
                    config: config.filter(|config| !config.is_null()),
                    days: None,
                    session_replay_days: days.map(i64::from),
                },
            );
        }
    }
    for (store, retention_signal, owner) in &telemetry {
        let of = if *retention_signal == signal::SESSION_REPLAYS {
            applications.get(owner)
        } else {
            owners.get(owner)
        };
        retention.insert(
            store.id.to_lowercase(),
            resolve_store_telemetry_retention(retention_signal, &project, of, max_days),
        );
    }
    Ok(retention)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_telemetry_kind_is_kept_by_its_own_signal() {
        assert_eq!(telemetry_retention_signal(Some("Logs")), Some(signal::LOGS));
        assert_eq!(
            telemetry_retention_signal(Some("Exceptions")),
            Some(signal::TRACES)
        );
        assert_eq!(
            telemetry_retention_signal(Some("AI Conversations")),
            Some(signal::TRACES)
        );
        assert_eq!(
            telemetry_retention_signal(Some("Metrics")),
            Some(signal::METRICS)
        );
        assert_eq!(
            telemetry_retention_signal(Some("Session Replays")),
            Some(signal::SESSION_REPLAYS)
        );
        assert_eq!(telemetry_retention_signal(Some("PostgreSQL")), None);
        assert_eq!(telemetry_retention_signal(None), None);
    }

    #[test]
    fn a_store_is_kept_as_its_service_or_else_its_project_says_and_its_longest_kind_is_named() {
        let project = ProjectRetention {
            config: Some(json!({ "logs": { "bySeverity": { "Error": 90 } } })),
            default_days: Some(30),
        };
        assert_eq!(
            resolve_store_telemetry_retention(signal::LOGS, &project, None, None),
            TelemetryStoreRetention {
                signal: signal::LOGS,
                days: 30,
                max_days: Some(90)
            }
        );
        // The server's maximum holds every kind to it.
        assert_eq!(
            resolve_store_telemetry_retention(signal::LOGS, &project, None, Some(60)),
            TelemetryStoreRetention {
                signal: signal::LOGS,
                days: 30,
                max_days: Some(60)
            }
        );
        let service = OwnerRetention {
            days: Some(7),
            ..OwnerRetention::default()
        };
        assert_eq!(
            resolve_store_telemetry_retention(signal::TRACES, &project, Some(&service), None),
            TelemetryStoreRetention {
                signal: signal::TRACES,
                days: 7,
                max_days: None
            }
        );
        assert_eq!(
            resolve_store_telemetry_retention(
                signal::METRICS,
                &ProjectRetention::default(),
                None,
                None
            ),
            TelemetryStoreRetention {
                signal: signal::METRICS,
                days: 15,
                max_days: None
            }
        );
    }

    #[test]
    fn a_replay_is_kept_as_its_application_says_raised_to_what_a_replay_may_be_kept_for() {
        let project = ProjectRetention {
            config: Some(json!({ "sessionReplay": { "default": 20 } })),
            default_days: Some(400),
        };
        let replays = |application: Option<&OwnerRetention>| {
            resolve_store_telemetry_retention(signal::SESSION_REPLAYS, &project, application, None)
                .days
        };
        assert_eq!(replays(None), 30);
        let own = |days: i64| OwnerRetention {
            session_replay_days: Some(days),
            ..OwnerRetention::default()
        };
        assert_eq!(replays(Some(&own(10))), 14);
        assert_eq!(replays(Some(&own(365))), 90);
        assert_eq!(replays(Some(&own(1))), 1);
        assert_eq!(
            resolve_store_telemetry_retention(
                signal::SESSION_REPLAYS,
                &ProjectRetention::default(),
                None,
                None
            )
            .days,
            7
        );
    }

    #[test]
    fn a_retention_is_written_as_an_auditor_files_it() {
        let retention = |days: i64, max_days: Option<i64>| TelemetryStoreRetention {
            signal: signal::LOGS,
            days,
            max_days,
        };
        assert_eq!(telemetry_retention_text(&retention(15, None)), "15 days");
        assert_eq!(telemetry_retention_text(&retention(1, None)), "1 day");
        assert_eq!(
            telemetry_retention_text(&retention(15, Some(90))),
            "15 days, some records up to 90 days"
        );
    }

    #[test]
    fn a_project_s_own_maximum_wins_and_zero_lifts_the_server_s() {
        assert_eq!(effective_max_days(Some(40), Some(30)), Some(40));
        assert_eq!(effective_max_days(Some(0), Some(30)), None);
        assert_eq!(effective_max_days(None, Some(30)), Some(30));
        assert_eq!(effective_max_days(None, None), None);
    }
}
