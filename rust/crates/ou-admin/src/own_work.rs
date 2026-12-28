//! Who does OneUptime's own work, as OneUptime Health judges it (#14399):
//!
//! - **Its own checks** (`own-checks`, Node's `OwnCheckRuns.ts`): the job
//!   that tells master admins what stopped, and the one that warns them
//!   before this server runs out of room, each note when they last ran. One
//!   that has not for a quarter of an hour says so here, since no message can
//!   say it: the one that would send it does not run.
//! - **The global Runners** (`global-runners`, Node's
//!   `GlobalRunnerHeartbeats.ts`): a Runner that heartbeated once and is
//!   silent for the alive window. Silence is measured in the time OneUptime
//!   was receiving, so its own downtime makes no Runner look silent.

use std::sync::{Arc, LazyLock};

use chrono::{DateTime, Duration, Utc};
use ou_cache::{CacheBackend, CacheError};
use ou_config::setup::InstallKind;
use ou_db_pg::server_products::{
    off_product_of_record_table, parse_server_products_settings,
    parse_server_products_starting_value, server_products_off,
};
use ou_setup::global_runner::BUNDLED_GLOBAL_RUNNER_ID;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check of OneUptime's own checks (`InstallationHealthCheck`).
pub const OWN_CHECKS_CHECK: &str = "own-checks";
/// The check of the global Runners.
pub const GLOBAL_RUNNERS_CHECK: &str = "global-runners";

/// Where `ServerAlerts:TellMasterAdmins` and
/// `InstanceHealth:EvaluateInstanceCapacity` note when they last ran
/// (`OwnCheckRuns`).
pub const SERVER_ALERTS_RUN_KEY: &str = "own-check-last-run-server-alerts";
pub const INSTANCE_CAPACITY_RUN_KEY: &str = "own-check-last-run-instance-capacity";

/// A check that has not run for longer than this is late
/// (`OWN_CHECKS_LATE_AFTER_MS`).
const LATE_AFTER: Duration = Duration::minutes(15);

/// A Runner silent for longer than this is (`RUNNER_ALIVE_WINDOW_IN_MINUTES`).
pub const RUNNER_ALIVE_WINDOW: Duration = Duration::minutes(5);

static PROCESS_STARTED_AT: LazyLock<DateTime<Utc>> = LazyLock::new(Utc::now);

/// When this process started: the earliest it can say that a check did not
/// run. Asked first as the server starts, so it is that time.
pub fn process_started_at() -> DateTime<Utc> {
    *PROCESS_STARTED_AT
}

/// When each of OneUptime's own checks last ran, as they noted it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OwnCheckRuns {
    /// The one that tells master admins what stopped.
    pub alerts: Option<DateTime<Utc>>,
    /// The one that warns them before this server runs out of room.
    pub capacity: Option<DateTime<Utc>>,
}

/// Reads when each check last ran.
pub async fn read_own_check_runs(
    cache: &Arc<dyn CacheBackend>,
) -> Result<OwnCheckRuns, CacheError> {
    let read = |raw: Option<String>| {
        raw.and_then(|raw| DateTime::parse_from_rfc3339(raw.trim()).ok())
            .map(|at| at.with_timezone(&Utc))
    };
    let (alerts, capacity) = tokio::try_join!(
        cache.get(SERVER_ALERTS_RUN_KEY),
        cache.get(INSTANCE_CAPACITY_RUN_KEY),
    )?;
    Ok(OwnCheckRuns {
        alerts: read(alerts),
        capacity: read(capacity),
    })
}

/// What `runs` say at `now`, to a process that has watched since
/// `watching_since` (`getOwnChecks`, `ownCheckFindings`): since when none of
/// the late ones ran, and what that keeps from being sent. A process that has
/// watched for no longer than a check may be late cannot tell one that
/// stopped from a server that was down itself, so it says nothing yet.
pub fn own_checks_finding(
    runs: &OwnCheckRuns,
    watching_since: DateTime<Utc>,
    now: DateTime<Utc>,
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    if now - watching_since <= LATE_AFTER {
        return None;
    }
    let late_since = |last_run: Option<DateTime<Utc>>| {
        let since = last_run.unwrap_or(watching_since);
        (now - since > LATE_AFTER).then_some(since)
    };
    let alerts = late_since(runs.alerts);
    let since = alerts.into_iter().chain(late_since(runs.capacity)).min()?;
    let catalogue = catalogue();
    let mut built = finding(
        "own-checks-not-running",
        InstallationHealthLevel::Fix,
        install_kind,
    )
    .time("time", since)
    .admin_path(catalogue.admin_path("queues"))
    .guide_path(catalogue.guide("queueWorkers"));
    if alerts.is_none() {
        // Master admins' alerts still go out: the capacity emails alone are late.
        built = built.words(catalogue.sentence("ownChecksCapacity"));
    }
    Some(built.build())
}

/// A global Runner, as the check reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalRunner {
    /// Its id.
    pub id: Uuid,
    /// Its name.
    pub name: Option<String>,
    /// Its last heartbeat; `None` when it never has.
    pub last_alive: Option<DateTime<Utc>>,
    /// When `Runner:UpdateLiveStatus` marked it offline; `None` while it is
    /// not marked. The Outage Notifications read it (`markedOfflineAt`).
    pub marked_offline_at: Option<DateTime<Utc>>,
}

/// A global Runner as read: its id, name, last heartbeat and offline mark.
type GlobalRunnerRow = (
    Uuid,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);

/// The global Runners (`GlobalRunnerHeartbeatsReader.read`); none while the
/// products whose work they run are switched off. `starting_products` is
/// `SERVER_PRODUCTS`.
pub async fn read_global_runners(
    pool: &PgPool,
    starting_products: &str,
) -> Result<Vec<GlobalRunner>, sqlx::Error> {
    let saved: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "serverProducts" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL"#,
    )
    .fetch_optional(pool)
    .await?;
    let saved = parse_server_products_settings(saved.flatten().as_ref());
    let starting = parse_server_products_starting_value(starting_products);
    let off = server_products_off(saved.as_ref(), &starting.off, false);
    if off_product_of_record_table("Runner", |product| off.contains_key(&product)).is_some() {
        return Ok(Vec::new());
    }
    let runners: Vec<GlobalRunnerRow> = sqlx::query_as(
        r#"SELECT "_id", "name", "lastAlive", "markedOfflineAt" FROM "Runner"
           WHERE "isGlobalRunner" = TRUE AND "deletedAt" IS NULL
           ORDER BY "name" ASC, "_id" ASC"#,
    )
    .fetch_all(pool)
    .await?;
    Ok(runners
        .into_iter()
        .map(|(id, name, last_alive, marked_offline_at)| GlobalRunner {
            id,
            name,
            last_alive,
            marked_offline_at,
        })
        .collect())
}

/// Each global Runner that heartbeated once and has not since
/// `silent_before`, the one silent longest first (`globalRunnerFindings`):
/// worth a look while another heartbeats, something to fix while none does.
pub fn global_runner_findings(
    runners: &[GlobalRunner],
    silent_before: DateTime<Utc>,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let mut silent: Vec<(DateTime<Utc>, &GlobalRunner)> = runners
        .iter()
        .filter_map(|runner| Some((runner.last_alive?, runner)))
        .filter(|(last_alive, _)| *last_alive <= silent_before)
        .collect();
    silent.sort_by_key(|(last_alive, _)| *last_alive);
    let is_another_heartbeating = runners
        .iter()
        .any(|runner| runner.last_alive.is_some_and(|at| at > silent_before));
    silent
        .into_iter()
        .map(|(last_alive, runner)| {
            let name = runner
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map_or_else(|| runner.id.to_string(), str::to_string);
            let mut built = finding(
                &format!("global-runner-silent-{}", runner.id),
                if is_another_heartbeating {
                    InstallationHealthLevel::Warn
                } else {
                    InstallationHealthLevel::Fix
                },
                install_kind,
            )
            .value("runner", name)
            .time("time", last_alive)
            .admin_path(catalogue.admin_path("globalRunners"))
            .guide_path(catalogue.guide("globalRunners"));
            if is_another_heartbeating {
                built = built.words(catalogue.sentence("globalRunnerSilentWithOthers"));
            }
            if runner.id == BUNDLED_GLOBAL_RUNNER_ID {
                built = built.fix(&catalogue.install_words("bundledGlobalRunner", install_kind));
            }
            built.build()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIND: InstallKind = InstallKind::DockerCompose;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_797_500_000, 0).unwrap_or_default()
    }

    #[tokio::test]
    async fn a_check_of_its_own_that_stopped_is_said_where_no_message_can_say_it() {
        let ago = |minutes: i64| Some(now() - Duration::minutes(minutes));
        let judge = |alerts, capacity, watching: i64| {
            own_checks_finding(
                &OwnCheckRuns { alerts, capacity },
                now() - Duration::minutes(watching),
                now(),
                KIND,
            )
        };
        assert_eq!(judge(ago(1), ago(14), 600), None);
        // This process has only just started: neither ran yet, or both last
        // ran before the server went down.
        assert_eq!(judge(None, None, 10), None);
        assert_eq!(judge(ago(60), ago(60), 10), None);
        let Some(both) = judge(ago(20), ago(600), 600) else {
            unreachable!("both are late");
        };
        assert_eq!(both.level, InstallationHealthLevel::Fix);
        assert!(both
            .sentence
            .contains(&crate::health_catalogue::format_time(
                now() - Duration::minutes(600)
            )));
        assert!(both.sentence.contains("no alert or capacity email"));
        let Some(capacity) = judge(ago(1), None, 60) else {
            unreachable!("the capacity check never ran in an hour");
        };
        assert!(
            capacity.sentence.starts_with("OneUptime's capacity check"),
            "{}",
            capacity.sentence
        );

        let cache: Arc<dyn CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(10));
        assert!(matches!(
            read_own_check_runs(&cache).await,
            Ok(runs) if runs == OwnCheckRuns::default()
        ));
        let kept = std::time::Duration::from_secs(60);
        for (key, value) in [
            (SERVER_ALERTS_RUN_KEY, now().to_rfc3339()),
            (INSTANCE_CAPACITY_RUN_KEY, "not a time".to_string()),
        ] {
            assert!(cache.set(key, value, kept).await.is_ok());
        }
        assert!(matches!(
            read_own_check_runs(&cache).await,
            Ok(OwnCheckRuns { alerts: Some(at), capacity: None }) if at == now()
        ));
        assert!(process_started_at() <= Utc::now());
    }

    #[test]
    fn a_silent_global_runner_is_to_fix_while_no_other_heartbeats() {
        let runner = |id: Uuid, name: &str, minutes: Option<i64>| GlobalRunner {
            id,
            name: Some(name.to_string()),
            last_alive: minutes.map(|minutes| now() - Duration::minutes(minutes)),
            marked_offline_at: None,
        };
        let silent_before = now() - RUNNER_ALIVE_WINDOW;
        let own = Uuid::from_u128(7);
        let judge = |runners: &[GlobalRunner]| global_runner_findings(runners, silent_before, KIND);
        assert!(judge(&[runner(own, "eu", Some(4)), runner(own, "new", None)]).is_empty());

        let none = judge(&[
            runner(own, " ", Some(10)),
            runner(BUNDLED_GLOBAL_RUNNER_ID, "Global Runner", Some(60)),
        ]);
        assert_eq!(none.len(), 2);
        assert_eq!(
            none[0].id,
            format!("global-runner-silent-{BUNDLED_GLOBAL_RUNNER_ID}"),
            "the one silent longest first"
        );
        assert_eq!(none[0].level, InstallationHealthLevel::Fix);
        assert!(none[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("GLOBAL_RUNNER_REPLICAS=0 in config.env")));
        assert!(none[1].sentence.starts_with(&own.to_string()));

        let with_another = judge(&[
            runner(own, "eu", Some(10)),
            runner(Uuid::from_u128(8), "us", Some(1)),
        ]);
        assert_eq!(with_another[0].level, InstallationHealthLevel::Warn);
        assert_eq!(
            with_another[0].admin_path.as_deref(),
            Some("/admin/settings/global-runners")
        );
        assert!(!with_another[0].sentence.contains("{{"));
    }
}
