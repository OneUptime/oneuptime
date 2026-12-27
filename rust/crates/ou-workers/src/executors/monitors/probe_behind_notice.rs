//! Tells the owners of a probe once that it is behind on the polls of its network devices
//! (Node's `NetworkDeviceProbeBehindNotice`): the monitors of these devices wait for it and page
//! nobody meanwhile, so somebody has to hear of it. Whoever could not be told is told by a later
//! run, as long as the probe is behind.

use super::probe_status::{start_telling_owners_of_probe, ProbeFlipCandidate, ProbeNews};
use crate::executors::owner_notifications::owners_told;
use crate::executors::support::ExecutorDeps;
use crate::notices_on_their_way;
use crate::user_notifications::UserNotificationService;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_admin::global_probes_behind::{roughly, DevicePollCapacity, DevicePollCapacitySource};
use ou_cache::{AtomicCacheBackend, CacheError};
use ou_i18n::figures::format_number;
use ou_runtime::job_failures::one_failed;
use sqlx::Row;
use std::time::Duration;
use uuid::Uuid;

/// Longer than a probe stays behind.
const TOLD_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How long a run that stopped while it told them keeps the next ones from it: less than the five
/// minutes between two runs.
const BEING_TOLD_FOR: Duration = Duration::from_secs(4 * 60);

/// A probe that is behind on the polls of its network devices, and what waits for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicePollsBehind {
    pub probe_id: Uuid,
    pub since: DateTime<Utc>,
    /// How far, as "6 minutes".
    pub behind_by: Option<String>,
    /// The devices that went so long without a poll that their monitors wait for the probe.
    pub waiting_devices: usize,
}

/// What a message about a probe that is behind says beyond its name and its status.
#[derive(Debug)]
pub(super) struct BehindNews {
    pub(super) since: DateTime<Utc>,
    pub(super) in_an_email: String,
    pub(super) in_an_sms: String,
    pub(super) in_a_call: &'static str,
}

impl BehindNews {
    fn new(behind: &DevicePollsBehind, capacity: Option<&DevicePollCapacity>) -> Self {
        let count = behind.waiting_devices;
        let devices = match count {
            1 => "1 of its network devices has".to_string(),
            _ => format!("{count} of its network devices have"),
        };
        let by = behind.behind_by.as_ref();
        let by = by.map_or_else(String::new, |by| format!(" by {by}"));
        let capacity = capacity.map_or_else(String::new, |capacity| {
            format!(" {}", what_it_needs(capacity))
        });
        Self {
            since: behind.since,
            in_an_email: format!("{devices} gone longer than three polling intervals without a poll because the probe is behind{by}. Their Network Device monitors keep the status of their last poll until the probe polls them, rather than saying the devices are offline, and a device that is down opens its incident when its poll comes.{capacity} The probe's page says what lets it catch up."),
            in_an_sms: format!("on its network device polls. The monitors of {count} of its devices keep their last status until it polls them."),
            in_a_call: "The monitors of its network devices keep their last status until it polls them.",
        }
    }
}

/// How many devices a probe polls a minute, how many it has to, and what to set so that it does
/// (`ProbeDevicePollCapacityUtil.describe`).
fn what_it_needs(capacity: &DevicePollCapacity) -> String {
    let about = |value: f64| format_number(roughly(value) as f64, "en");
    let polls = match roughly(capacity.polls_per_minute) {
        1 => "1 device".to_string(),
        _ => format!("{} devices", about(capacity.polls_per_minute)),
    };
    let due = about(capacity.polls_due_per_minute);
    if capacity.is_catching_up {
        return format!("It polls about {polls} a minute, more than the {due} it needs to poll each as often as set, so it is catching up.");
    }
    let facts = format!("It polls about {polls} a minute; to poll each as often as set, it needs to poll about {due}.");
    let setting = "PROBE_NETWORK_DEVICE_POLL_CONCURRENCY";
    match (
        capacity.suggested_copies,
        capacity.suggested_polls_at_once_each,
    ) {
        (Some(1), Some(value)) => {
            format!("{facts} To keep up, set {setting} to {value} on the probe and restart it.")
        }
        (Some(copies), Some(value)) => format!(
            "{facts} To keep up, run {copies} copies of the probe with {setting} set to {value} on each."
        ),
        _ => facts,
    }
}

/// Tells the owners of these probes, once for each time that a probe falls behind, and waits for
/// nobody's mail server. Who runs the server hears of its global probes from OneUptime Health.
pub async fn tell_owners_of_waiting_devices(
    deps: &ExecutorDeps,
    capacities: &dyn DevicePollCapacitySource,
    probes: &[DevicePollsBehind],
) {
    for behind in probes {
        if let Err(err) = tell_once(deps, capacities, behind).await {
            tracing::error!(probe_id = %behind.probe_id, error = %err, "the owners of a probe that is behind on its network devices could not be told");
            one_failed("probes", &err);
        }
    }
}

async fn tell_once(
    deps: &ExecutorDeps,
    capacities: &dyn DevicePollCapacitySource,
    behind: &DevicePollsBehind,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let row = sqlx::query(
        r#"SELECT "projectId", "name", "description" FROM "Probe"
           WHERE "_id" = $1 AND "projectId" IS NOT NULL AND "isGlobalProbe" IS NOT TRUE
             AND "deletedAt" IS NULL"#,
    )
    .bind(behind.probe_id)
    .fetch_optional(&deps.pool)
    .await?;
    let Some(row) = row else {
        return Ok(());
    };
    let probe = ProbeFlipCandidate {
        id: behind.probe_id,
        project_id: row.try_get("projectId")?,
        name: row
            .try_get::<Option<String>, _>("name")?
            .unwrap_or_default(),
        description: row
            .try_get::<Option<String>, _>("description")?
            .unwrap_or_default(),
        previous_status: None,
        last_alive: None,
        is_global_probe: false,
        new_status: "connected",
    };
    let key = format!(
        "network-device-probe-behind-told:{}:{}",
        behind.probe_id,
        behind.since.to_rfc3339_opts(SecondsFormat::Millis, true)
    );
    let claims = deps.effective_claims();
    if !claims
        .set_if_absent(&key, "1".to_string(), BEING_TOLD_FOR)
        .await?
    {
        return Ok(());
    }
    let capacity = capacities.capacity(behind.probe_id).await;
    let news = BehindNews::new(behind, capacity.as_ref());
    let service = UserNotificationService::from_executor_deps(deps);
    let news = ProbeNews::Behind(&news);
    let being_told = start_telling_owners_of_probe(deps, &service, &probe, news).await;
    let probe_id = probe.id;
    notices_on_their_way::start(async move {
        let (_, not_told) = owners_told(being_told).await;
        if !not_told.is_empty() {
            tracing::warn!(%probe_id, "{} of the notices that a probe is behind on its network devices could not be given, and a later run tries again: {}", not_told.len(), not_told.join("; "));
        }
        if let Err(error) = note_told(&*claims, &key, not_told.is_empty()).await {
            tracing::error!(%probe_id, %error, "could not note whether the owners of a probe were told that it is behind; a later run tells whoever was not");
        }
    });
    Ok(())
}

/// Notes that everybody was told, or leaves the others to the next run: who was told is noted on
/// their own row too, so that nobody is told twice.
async fn note_told(
    claims: &dyn AtomicCacheBackend,
    key: &str,
    is_everybody: bool,
) -> Result<(), CacheError> {
    claims.take(key).await?;
    if is_everybody {
        claims.set_if_absent(key, "1".to_string(), TOLD_FOR).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// `tests/fixtures/node_probe_behind_notices.json` holds what Node wrote of the same probes.
    #[test]
    fn an_email_says_what_waits_and_what_lets_the_probe_keep_up(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let recorded = include_str!("../../../tests/fixtures/node_probe_behind_notices.json");
        let recorded: Value = serde_json::from_str(recorded)?;
        let notices = recorded["notices"].as_array().ok_or("no notices")?;
        assert_eq!(notices.len(), 5);
        for notice in notices {
            let behind = DevicePollsBehind {
                probe_id: Uuid::nil(),
                since: Utc::now(),
                behind_by: serde_json::from_value(notice["behindBy"].clone())?,
                waiting_devices: serde_json::from_value(notice["waitingDevices"].clone())?,
            };
            let capacity = DevicePollCapacity::read(&notice["capacity"]);
            let news = BehindNews::new(&behind, capacity.as_ref());
            assert_eq!(notice["said"], news.in_an_email);
        }
        Ok(())
    }
}
