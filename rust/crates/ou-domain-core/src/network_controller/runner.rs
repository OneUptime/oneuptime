//! One scheduled read of a network controller connection, as Node's
//! `NetworkControllerReadRunner` runs it: Meraki is read from where the last read stopped, the
//! traffic is stored (a window already stored is left out), filed under the devices its
//! appliances are, and then what Meraki says of the devices and of what is plugged into them
//! is recorded. Each of those can fail without the others: the summary says so and the next
//! read tries again. What the read did, where the next one carries on and when that is are
//! written on the connection.

use super::inventory::{record_inventory, ReadBy};
use super::matching::{find_holders, judge_controller_devices, to_serial_key};
use super::meraki::{
    read_meraki_settings, redact, ControllerDevice, ListError, MerakiBudget, MerakiClient,
    MerakiEndpoint, MerakiFailure, MerakiSettings,
};
use super::reader::{
    iso, organization_name_of, read_meraki, ControllerRead, PullState, BACKFILL_MS,
};
use super::store::{Refile, TrafficStore};
use super::summary::{count_unadded, ReadStatus, ReadSummary};
use super::topology::record_topology;
use super::usage::{usage_row_batches, DeviceMatches, RowOwner};
use crate::cloud_savings::cloud::FailureKind;
use chrono::{DateTime, Duration, TimeDelta, Utc};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// The requests one read makes, at most (`NETWORK_CONTROLLER_READ_MAX_REQUESTS`): five minutes
/// of them at three a second.
const MAX_REQUESTS: usize = 900;
/// How long one read asks (`NETWORK_CONTROLLER_READ_MAX_DURATION_MS`).
const MAX_DURATION: StdDuration = StdDuration::from_secs(6 * 60);
/// The read intervals offered (`NETWORK_CONTROLLER_READ_INTERVALS_IN_MINUTES`), and the one a
/// connection without any has.
const READ_INTERVALS: [i64; 5] = [5, 10, 15, 30, 60];
/// `DEFAULT_NETWORK_CONTROLLER_READ_INTERVAL_IN_MINUTES`.
pub const DEFAULT_READ_INTERVAL: i64 = 5;
/// The days of traffic kept (`MAX_NETWORK_TRAFFIC_RANGE_DAYS`).
const TRAFFIC_DAYS: i64 = 31;

/// `INVENTORY_NOT_RECORDED_WARNING`.
pub const INVENTORY_NOT_RECORDED_WARNING: &str =
    "The devices' details could not be filled in from Meraki this time: the next read tries again.";
/// `TOPOLOGY_NOT_RECORDED_WARNING`.
pub const TOPOLOGY_NOT_RECORDED_WARNING: &str =
    "The map could not be updated from Meraki this time: the next read tries again.";
/// What a project that may not keep traffic is told.
pub const NOT_IN_PLAN: &str = "Network traffic from Meraki is not part of this project's plan, or telemetry ingestion is turned off.";

/// What a read came to (`NetworkControllerReadOutcome`).
#[derive(Debug, Clone, PartialEq)]
pub enum ReadOutcome {
    /// The connection is gone or off, or its project may not keep traffic.
    Skipped,
    /// The read ran; what it did.
    Ran(Box<ReadSummary>),
}

/// `readNetworkControllerReadInterval`.
pub fn read_interval(config: Option<&Value>) -> i64 {
    config
        .and_then(|config| config.get("readIntervalInMinutes"))
        .and_then(|minutes| {
            minutes
                .as_f64()
                .or_else(|| minutes.as_str()?.trim().parse().ok())
        })
        .and_then(|minutes| {
            READ_INTERVALS
                .into_iter()
                .find(|interval| *interval as f64 == minutes)
        })
        .unwrap_or(DEFAULT_READ_INTERVAL)
}

/// `nextPullAt`: an unfinished read carries on in a minute (five when Meraki asked for fewer
/// requests), a refused key is tried again in an hour, anything else that failed in a quarter.
fn next_pull_at(
    now: DateTime<Utc>,
    interval: i64,
    status: ReadStatus,
    failure: Option<FailureKind>,
    was_rate_limited: bool,
) -> DateTime<Utc> {
    let interval = Duration::minutes(interval.max(1));
    let wait = match status {
        ReadStatus::Success => interval,
        ReadStatus::Partial if was_rate_limited => interval.min(Duration::minutes(5)),
        ReadStatus::Partial => interval.min(Duration::minutes(1)),
        ReadStatus::Failed => match failure {
            Some(FailureKind::Authentication | FailureKind::Permission) => Duration::hours(1),
            _ => interval.max(Duration::minutes(15)),
        },
    };
    now + wait
}

/// Reads connections.
#[derive(Debug)]
pub struct ControllerReader<'a> {
    /// The primary database.
    pub pool: &'a PgPool,
    /// Where the traffic is kept; `None` on a server without it, where a read fails.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// The server's environment.
    pub env: &'a EnvSource,
    /// Where the requests go: the connection's region unless a test says otherwise.
    pub meraki: Option<MerakiEndpoint>,
}

/// The connection, as a read needs it.
struct Connection {
    id: Uuid,
    project_id: Uuid,
    name: String,
    config: Option<Value>,
    secrets: Option<String>,
    state: PullState,
    previous: ReadSummary,
}

/// What a read that ran found and left.
struct Finished {
    summary: ReadSummary,
    state: PullState,
    organization_name: String,
}

impl ControllerReader<'_> {
    /// `run`: reads the connection once. What went wrong is on the connection; an error here
    /// is a database that cannot even say what the connection is.
    pub async fn run(
        &self,
        connection_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<ReadOutcome, sqlx::Error> {
        let started = Instant::now();
        let Some(connection) = self.load(connection_id).await? else {
            return Ok(ReadOutcome::Skipped);
        };
        let interval = read_interval(connection.config.as_ref());
        if !self.is_telemetry_allowed(connection.project_id).await? {
            sqlx::query(
                r#"UPDATE "NetworkControllerConnection"
                   SET "lastPulledAt" = $2, "lastError" = $3, "nextPullAt" = $4, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(connection.id)
            .bind(now)
            .bind(NOT_IN_PLAN)
            .bind(now + Duration::days(1))
            .execute(self.pool)
            .await?;
            return Ok(ReadOutcome::Skipped);
        }
        let mut api_key = String::new();
        let summary = match self.read(&connection, now, started, &mut api_key).await {
            Ok(finished) => {
                let next = next_pull_at(
                    now,
                    interval,
                    finished.summary.status,
                    None,
                    finished.summary.was_rate_limited,
                );
                self.record_success(&connection, now, next, &finished).await;
                finished.summary
            }
            Err(failure) => {
                let mut summary = connection.previous.clone();
                summary.status = ReadStatus::Failed;
                summary.failure_kind = Some(failure.kind);
                summary.was_rate_limited = failure.kind == FailureKind::RateLimited;
                summary.duration_ms = started.elapsed().as_millis() as u64;
                summary.finished_at = iso(Utc::now());
                let next =
                    next_pull_at(now, interval, ReadStatus::Failed, Some(failure.kind), false);
                let message = redact(&failure.message, &api_key);
                self.record_failure(&connection, now, next, &message, &summary)
                    .await;
                summary
            }
        };
        Ok(ReadOutcome::Ran(Box::new(summary)))
    }

    async fn load(&self, connection_id: Uuid) -> Result<Option<Connection>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "projectId", "name", "config", "secrets"::text AS "secrets", "pullState",
                 "lastPullResult"
               FROM "NetworkControllerConnection"
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND "isEnabled" = true"#,
        )
        .bind(connection_id)
        .fetch_optional(self.pool)
        .await?;
        row.map(|row| {
            let state: Option<Value> = row.try_get("pullState")?;
            let previous: Option<Value> = row.try_get("lastPullResult")?;
            Ok(Connection {
                id: connection_id,
                project_id: row.try_get("projectId")?,
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                config: row.try_get("config")?,
                secrets: row.try_get("secrets")?,
                state: PullState::read(state.as_ref()),
                previous: ReadSummary::previous(previous.as_ref()),
            })
        })
        .transpose()
    }

    /// `LlmConnectionPullRunner.isTelemetryAllowed`: ingestion is on, and a reseller's project
    /// may only when the reseller's plan has telemetry.
    async fn is_telemetry_allowed(&self, project_id: Uuid) -> Result<bool, sqlx::Error> {
        let is_off =
            self.env
                .parse_switch("DISABLE_TELEMETRY_INGESTION", false, false, &mut Vec::new());
        if is_off {
            return Ok(false);
        }
        let allowed: Option<bool> = sqlx::query_scalar(
            r#"SELECT p."resellerId" IS NULL OR COALESCE(r."enableTelemetryFeatures", false)
               FROM "Project" p
               LEFT JOIN "Reseller" r ON r."_id" = p."resellerId" AND r."deletedAt" IS NULL
               WHERE p."_id" = $1 AND p."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(self.pool)
        .await?;
        Ok(allowed.unwrap_or(false))
    }

    async fn read(
        &self,
        connection: &Connection,
        now: DateTime<Utc>,
        started: Instant,
        api_key: &mut String,
    ) -> Result<Finished, MerakiFailure> {
        let settings = read_meraki_settings(
            connection.config.as_ref(),
            connection.secrets.as_deref(),
            self.env,
        )
        .map_err(did_not_complete)?;
        api_key.clone_from(&settings.api_key);
        let cluster = self
            .env
            .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
            .unwrap_or_else(|| "oneuptime".to_string());
        let store = TrafficStore {
            client: self.clickhouse.ok_or_else(|| {
                did_not_complete("this server has no telemetry store.".to_string())
            })?,
            cluster: &cluster,
            project_id: connection.project_id,
            connection_id: connection.id,
        };
        // A little further back than a read goes, for a window that began before it.
        let since = now - TimeDelta::milliseconds(BACKFILL_MS) - Duration::hours(1);
        let ends = store.window_ends(since).await.map_err(did_not_complete)?;
        let state = connection.state.clone().reconcile(&ends);
        let read = self.read_meraki(&settings, state).await?;
        let matches = match_appliances(self.pool, connection.project_id, &read.appliances)
            .await
            .map_err(|error| did_not_complete(error.to_string()))?;
        let rows_written = self
            .store_traffic(&store, connection, &read, &matches, now)
            .await
            .map_err(did_not_complete)?;
        let mut state = read.next_state.clone();
        self.refile(&store, &matches, &connection.state, &mut state, now)
            .await;
        let summary = self
            .record_devices(connection, &settings, &read, &matches, now)
            .await;
        let summary = ReadSummary {
            rows_written,
            duration_ms: started.elapsed().as_millis() as u64,
            finished_at: iso(Utc::now()),
            ..summary
        };
        Ok(Finished {
            summary,
            state,
            organization_name: read.organization_name,
        })
    }

    async fn read_meraki(
        &self,
        settings: &MerakiSettings,
        state: PullState,
    ) -> Result<ControllerRead, MerakiFailure> {
        let endpoint = self
            .meraki
            .clone()
            .unwrap_or_else(|| MerakiEndpoint::of_region(&settings.region));
        let budget = MerakiBudget {
            max_requests: MAX_REQUESTS,
            max_duration: MAX_DURATION,
        };
        let read = async {
            let client = MerakiClient::new(endpoint, &settings.api_key, budget)?;
            read_meraki(client, settings, state, &Utc::now).await
        };
        read.await.map_err(|error| match error {
            ListError::Provider(failure) => failure,
            ListError::BudgetSpent => {
                did_not_complete("The read reached its limit for this run.".to_string())
            }
        })
    }

    /// The records of the windows not stored yet, stored; how many rows that were.
    async fn store_traffic(
        &self,
        store: &TrafficStore<'_>,
        connection: &Connection,
        read: &ControllerRead,
        matches: &DeviceMatches,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let stored = store.stored_windows(&read.windows).await?;
        let owner = RowOwner {
            project_id: connection.project_id,
            connection_id: connection.id,
            ingested_at: now,
        };
        let mut written = 0;
        for batch in usage_row_batches(&read.records, &stored, owner, matches) {
            store.insert(&batch).await?;
            written += batch.len() as u64;
        }
        Ok(written)
    }

    /// The traffic stored before its appliances were devices here, moved to them
    /// (`getPendingRefile`, `refile`). When it fails the next read tries again.
    async fn refile(
        &self,
        store: &TrafficStore<'_>,
        matches: &DeviceMatches,
        filed: &PullState,
        state: &mut PullState,
        now: DateTime<Utc>,
    ) {
        let pending = |found: &HashMap<String, Uuid>, filed: &BTreeMap<String, String>| {
            let mut moves: Vec<(String, Uuid)> = found
                .iter()
                .filter(|(key, device)| filed.get(*key) != Some(&device.to_string()))
                .map(|(key, device)| (key.clone(), *device))
                .collect();
            moves.sort();
            moves
        };
        let refile = Refile {
            appliances: pending(&matches.by_serial, &filed.filed_appliances),
            networks: pending(&matches.by_network, &filed.filed_networks),
        };
        let since = now - Duration::days(TRAFFIC_DAYS + 1);
        match store.refile(&refile, since).await {
            Ok(_) => {
                let now_filed = |found: &HashMap<String, Uuid>| {
                    found
                        .iter()
                        .map(|(key, device)| (key.clone(), device.to_string()))
                        .collect()
                };
                state.filed_appliances = now_filed(&matches.by_serial);
                state.filed_networks = now_filed(&matches.by_network);
            }
            Err(error) => {
                tracing::error!(
                    "Network controller connection {}: the traffic stored before its appliances were devices could not be filed under them; the next read tries again: {error}",
                    store.connection_id
                );
                state.filed_appliances = filed.filed_appliances.clone();
                state.filed_networks = filed.filed_networks.clone();
            }
        }
    }

    /// What Meraki says of the devices and of what is plugged into what, recorded, and the
    /// summary of the read with what that did.
    async fn record_devices(
        &self,
        connection: &Connection,
        settings: &MerakiSettings,
        read: &ControllerRead,
        matches: &DeviceMatches,
        now: DateTime<Utc>,
    ) -> ReadSummary {
        let previous = &connection.previous;
        let mut summary = ReadSummary {
            status: if read.complete {
                ReadStatus::Success
            } else {
                ReadStatus::Partial
            },
            organization_name: read.organization_name.clone(),
            network_count: read.network_count as u64,
            appliance_count: read.appliances.len() as u64,
            matched_device_count: matches.by_serial.len() as u64,
            uplink_windows: read.uplink_windows as u64,
            newest_uplink_at: read
                .newest_uplink_at
                .map(iso)
                .or_else(|| previous.newest_uplink_at.clone()),
            analytics_networks: read.analytics_networks as u64,
            analytics_networks_waiting: read.analytics_networks_waiting as u64,
            traffic_analysis_off_networks: read.traffic_analysis_off_networks as u64,
            request_count: read.request_count as u64,
            was_rate_limited: read.was_rate_limited,
            warnings: read.warnings.clone(),
            failure_kind: None,
            ..previous.clone()
        };
        let name = [
            connection.name.as_str(),
            read.organization_name.as_str(),
            settings.organization_name.as_str(),
        ]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or("");
        let read_by = ReadBy {
            project_id: connection.project_id,
            connection_id: connection.id,
            name,
            read_at: now,
        };
        let is_complete = read.is_device_list_complete;
        let inventory = match record_inventory(self.pool, read_by, &read.devices, is_complete).await
        {
            Ok(inventory) => inventory,
            Err(error) => {
                tracing::error!(
                        "Network controller connection {}: the devices' details could not be recorded: {error}",
                        connection.id
                    );
                summary
                    .warnings
                    .push(INVENTORY_NOT_RECORDED_WARNING.to_string());
                return summary;
            }
        };
        summary.devices = Some((
            inventory.device_count as u64,
            inventory.described_device_count as u64,
        ));
        match record_topology(self.pool, read_by, read, &inventory).await {
            Ok(topology) => {
                // What was not asked this time stays as it was.
                if !read.clients.is_empty() {
                    summary.clients = Some((
                        topology.placed_client_count as u64,
                        topology.unplaced_device_count as u64,
                    ));
                }
                if !read.link_network_ids.is_empty() {
                    summary.linked_device_count = Some(topology.linked_device_count as u64);
                }
            }
            Err(error) => {
                tracing::error!(
                    "Network controller connection {}: what is plugged into what could not be recorded: {error}",
                    connection.id
                );
                summary
                    .warnings
                    .push(TOPOLOGY_NOT_RECORDED_WARNING.to_string());
            }
        }
        match find_holders(self.pool, connection.project_id, &read.devices).await {
            Ok(holders) => {
                let matched: HashSet<String> = inventory
                    .matches
                    .values()
                    .map(|matched| to_serial_key(&matched.device.serial))
                    .filter(|serial| !serial.is_empty())
                    .collect();
                let verdicts = judge_controller_devices(&read.devices, &matched, &holders);
                summary.unadded_devices = Some(count_unadded(&read.devices, &verdicts));
            }
            Err(error) => tracing::error!(
                "Network controller connection {}: the devices that are not network devices could not be counted: {error}",
                connection.id
            ),
        }
        summary
    }

    async fn record_success(
        &self,
        connection: &Connection,
        now: DateTime<Utc>,
        next: DateTime<Utc>,
        finished: &Finished,
    ) {
        // The organization's name as Meraki says it now, beside whatever the person set
        // meanwhile.
        let name = Some(&finished.organization_name).filter(|name| {
            !name.is_empty() && **name != organization_name_of(connection.config.as_ref())
        });
        let rename = name.map(|name| {
            Value::Object(Map::from_iter([(
                "organizationName".to_string(),
                json!(name),
            )]))
        });
        let recorded = sqlx::query(
            r#"UPDATE "NetworkControllerConnection"
               SET "lastPulledAt" = $2, "lastSuccessfulPullAt" = $2, "lastError" = NULL,
                 "lastPullResult" = $3, "pullState" = $4, "nextPullAt" = $5,
                 "config" = CASE WHEN $6::jsonb IS NULL THEN "config"
                                 ELSE COALESCE("config", '{}'::jsonb) || $6::jsonb END,
                 "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection.id)
        .bind(now)
        .bind(finished.summary.to_json())
        .bind(finished.state.to_json())
        .bind(next)
        .bind(rename)
        .execute(self.pool)
        .await;
        not_recorded(connection.id, recorded);
    }

    async fn record_failure(
        &self,
        connection: &Connection,
        now: DateTime<Utc>,
        next: DateTime<Utc>,
        message: &str,
        summary: &ReadSummary,
    ) {
        let recorded = sqlx::query(
            r#"UPDATE "NetworkControllerConnection"
               SET "lastPulledAt" = $2, "lastError" = $3, "lastPullResult" = $4,
                 "nextPullAt" = $5, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection.id)
        .bind(now)
        .bind(message)
        .bind(summary.to_json())
        .bind(next)
        .execute(self.pool)
        .await;
        not_recorded(connection.id, recorded);
    }
}

/// `record`'s own failure is the log's: the next read says how the connection is.
fn not_recorded(connection_id: Uuid, recorded: Result<sqlx::postgres::PgQueryResult, sqlx::Error>) {
    if let Err(error) = recorded {
        tracing::error!(
            "Network controller connection {connection_id}: the read's outcome could not be recorded: {error}"
        );
    }
}

/// `LlmProviderError.from` of what is no answer of Meraki's.
fn did_not_complete(reason: String) -> MerakiFailure {
    MerakiFailure::new(
        FailureKind::Unavailable,
        format!("Meraki read did not complete: {reason}"),
    )
}

/// `NetworkControllerDeviceMatcher.match`: the device here each appliance is, by serial, by
/// MAC, or by what a controller's reading says; and each network's first such appliance.
async fn match_appliances(
    pool: &PgPool,
    project_id: Uuid,
    appliances: &[ControllerDevice],
) -> Result<DeviceMatches, sqlx::Error> {
    let mut matches = DeviceMatches::default();
    if appliances.is_empty() {
        return Ok(matches);
    }
    let serials: Vec<String> = appliances
        .iter()
        .map(|appliance| to_serial_key(&appliance.serial))
        .collect();
    let macs: Vec<String> = appliances
        .iter()
        .map(|appliance| appliance.mac.clone())
        .filter(|mac| !mac.is_empty())
        .collect();
    let rows = sqlx::query(
        r#"SELECT nd."_id", upper(btrim(COALESCE(nd."serialNumber", ''))) AS "serial",
             lower(btrim(COALESCE(nd."macAddress", ''))) AS "mac",
             upper(btrim(COALESCE(
               nd."discoveredDetails" -> 'controller' -> 'values' ->> 'serialNumber', ''
             ))) AS "saidSerial"
           FROM "NetworkDevice" AS nd
           WHERE nd."projectId" = $1 AND nd."deletedAt" IS NULL
             AND (
               upper(btrim(nd."serialNumber")) = ANY($2::text[])
               OR lower(btrim(nd."macAddress")) = ANY($3::text[])
               OR upper(btrim(nd."discoveredDetails" -> 'controller' -> 'values' ->> 'serialNumber')) = ANY($2::text[])
             )
           ORDER BY nd."createdAt" ASC, nd."_id" ASC"#,
    )
    .bind(project_id)
    .bind(&serials)
    .bind(&macs)
    .fetch_all(pool)
    .await?;
    let mut by: [HashMap<String, Uuid>; 3] = Default::default();
    for row in &rows {
        let id: Uuid = row.try_get("_id")?;
        for (held, column) in by.iter_mut().zip(["serial", "mac", "saidSerial"]) {
            let key: String = row.try_get(column)?;
            if !key.is_empty() {
                held.entry(key).or_insert(id);
            }
        }
    }
    let [by_serial, by_mac, by_said_serial] = by;
    let mut sorted: Vec<&ControllerDevice> = appliances.iter().collect();
    sorted.sort_by(|a, b| a.serial.cmp(&b.serial));
    for appliance in sorted {
        let serial = to_serial_key(&appliance.serial);
        let device = by_serial
            .get(&serial)
            .or_else(|| by_mac.get(&appliance.mac))
            .or_else(|| by_said_serial.get(&serial));
        if let Some(device) = device {
            matches.by_serial.insert(appliance.serial.clone(), *device);
            matches
                .by_network
                .entry(appliance.controller_network_id.clone())
                .or_insert(*device);
        }
    }
    Ok(matches)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_965_600, 0).unwrap_or_default()
    }

    #[test]
    fn the_next_read_is_when_it_is_worth_one() {
        let in_minutes = |interval, status, failure, limited| {
            (next_pull_at(now(), interval, status, failure, limited) - now()).num_minutes()
        };
        use FailureKind::{Authentication, Permission, Unavailable};
        assert_eq!(in_minutes(10, ReadStatus::Success, None, true), 10);
        assert_eq!(in_minutes(10, ReadStatus::Partial, None, false), 1);
        assert_eq!(in_minutes(10, ReadStatus::Partial, None, true), 5);
        assert_eq!(
            in_minutes(5, ReadStatus::Failed, Some(Unavailable), false),
            15
        );
        assert_eq!(
            in_minutes(30, ReadStatus::Failed, Some(Unavailable), false),
            30
        );
        for refused in [Authentication, Permission] {
            assert_eq!(in_minutes(5, ReadStatus::Failed, Some(refused), false), 60);
        }
    }

    #[test]
    fn a_connection_is_read_every_five_minutes_unless_it_says_otherwise() {
        assert_eq!(read_interval(None), 5);
        assert_eq!(
            read_interval(Some(&json!({ "readIntervalInMinutes": 30 }))),
            30
        );
        assert_eq!(
            read_interval(Some(&json!({ "readIntervalInMinutes": "15" }))),
            15
        );
        assert_eq!(
            read_interval(Some(&json!({ "readIntervalInMinutes": 7 }))),
            5
        );
    }
}
