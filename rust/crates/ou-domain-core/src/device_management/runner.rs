//! One scheduled read of a device management connection, as Node's
//! `DeviceManagementReadRunner` runs it.
//!
//! The service's fleet is listed, the check-ins and batteries the list does not tell are asked
//! for one by one while the read's budget lasts, and the stored devices are brought in line
//! with it. Then the apps of the devices whose turn it is are read, each device's host in
//! Inventory is recorded, and how long since each checked in is kept for its alerts. Each of
//! those can fail without the others: the summary says so and the next read tries again. What
//! the read did, where the next one carries on and when that is are written on the connection.

use super::api::{Budget, Failure, Stop};
use super::check_ins::{record_check_ins, record_connection_reads, ReadConnection, ReadWent};
use super::device::{date, iso, status_of, FleetRead, Provider, Status};
use super::hosts::{record_hosts, release_devices};
use super::session::Session;
use super::settings::{read_interval, read_secrets, read_settings, tenant_of};
use super::summary::FleetSummary;
use super::sync::{apply_plan, load_devices, plan_sync, write_apps, Owner, StoredDevice};
use super::transport::Transport;
use crate::cloud_savings::cloud::FailureKind;
use crate::network_controller::runner::{is_telemetry_allowed, next_pull_at};
use crate::network_controller::summary::{failure_kind_word, ReadStatus};
use chrono::{DateTime, Duration, Utc};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// What one read may ask (`DEVICE_MANAGEMENT_READ_MAX_REQUESTS`, `..._MAX_DURATION_MS`).
const BUDGET: Budget = Budget {
    max_requests: 1500,
    max_duration: StdDuration::from_secs(6 * 60),
    longest_pause: StdDuration::from_secs(60),
};
/// The devices whose apps one read asks for (`MAX_APP_DEVICES_PER_READ`).
const MAX_APP_DEVICES_PER_READ: usize = 300;
/// The devices whose last check-in one read asks for (`MAX_CHECK_IN_LOOKUPS_PER_READ`).
const MAX_CHECK_IN_LOOKUPS: usize = 50;
/// Those whose battery it asks for (`MAX_BATTERY_LOOKUPS_PER_READ`).
const MAX_BATTERY_LOOKUPS: usize = 200;
/// The detail that says up to which check-in a battery was asked for.
const BATTERY_READ_AT_CHECK_IN: &str = "batteryReadAtCheckIn";

/// What a project that may not import devices is told.
pub const NOT_IN_PLAN: &str =
    "Importing devices is not part of this project's plan, or telemetry ingestion is turned off.";
/// `INVENTORY_NOT_RECORDED_WARNING`.
pub const INVENTORY_NOT_RECORDED_WARNING: &str =
    "The devices' hosts in Inventory could not be updated this time: the next read tries again.";
/// `APPS_NOT_READ_WARNING`.
pub const APPS_NOT_READ_WARNING: &str =
    "Some devices' apps could not be read this time: the next read tries again.";
/// `CHECK_INS_NOT_RECORDED_WARNING`.
pub const CHECK_INS_NOT_RECORDED_WARNING: &str = "How long since each device checked in could not be recorded this time, so its alerts have nothing new to read: the next read tries again.";
/// `CONNECTION_READ_NOT_RECORDED_WARNING`.
pub const CONNECTION_READ_NOT_RECORDED_WARNING: &str = "How this read went could not be recorded for the connection's own alert this time: the next read tries again.";
/// `BATTERIES_NOT_READ_WARNING`.
pub const BATTERIES_NOT_READ_WARNING: &str =
    "Some devices' battery levels could not be read this time: the next read tries again.";

/// What a read came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FleetOutcome {
    /// The connection is gone or off, or its project may not import devices.
    Skipped,
    /// The server stops: the devices were not listed to the end, and are listed again a minute
    /// later.
    Stopped,
    /// The read ran; what it did.
    Ran(Box<FleetSummary>),
}

/// Reads connections.
#[derive(Debug)]
pub struct FleetReader<'a> {
    /// The primary database.
    pub pool: &'a PgPool,
    /// Where the readings are kept.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// The server's environment.
    pub env: &'a EnvSource,
    /// What sends the requests.
    pub transport: Arc<dyn Transport>,
    /// Waits between requests are cut to this, where a test says so.
    pub longest_pause: Option<StdDuration>,
}

/// Where the reads got to (`DeviceManagementPullState`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PullState {
    check_in_cursor: Option<DateTime<Utc>>,
    /// When each device that was never seen to check in was asked after.
    lookups: HashMap<String, DateTime<Utc>>,
}

impl PullState {
    fn read(value: Option<&Value>) -> Self {
        let lookups = value
            .and_then(|state| state.get("checkInLookups"))
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(id, at)| Some((id.clone(), date(Some(at))?)))
            .collect();
        Self {
            check_in_cursor: date(value.and_then(|state| state.get("checkInCursor"))),
            lookups,
        }
    }

    fn to_json(&self) -> Value {
        let mut state = Map::new();
        if let Some(cursor) = self.check_in_cursor {
            state.insert("checkInCursor".to_string(), json!(iso(cursor)));
        }
        if !self.lookups.is_empty() {
            let lookups: Map<String, Value> = self
                .lookups
                .iter()
                .map(|(id, at)| (id.clone(), json!(iso(*at))))
                .collect();
            state.insert("checkInLookups".to_string(), Value::Object(lookups));
        }
        Value::Object(state)
    }

    /// `getCheckInWindowStart`: where the last read stopped, a little before; a month back at
    /// most.
    fn check_in_since(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        let earliest = now - Duration::days(30);
        self.check_in_cursor.map_or(earliest, |cursor| {
            earliest.max(cursor.min(now) - Duration::minutes(5))
        })
    }
}

/// `getCheckInLookups`: the listed devices no check-in is known of, those asked after longest
/// ago first, each once a day.
fn check_in_lookups(
    listed: &[String],
    known: &HashSet<&str>,
    lookups: &HashMap<String, DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Vec<String> {
    let mut due: Vec<(Option<DateTime<Utc>>, &String)> = listed
        .iter()
        .filter(|id| !known.contains(id.as_str()))
        .map(|id| (lookups.get(id).copied(), id))
        .filter(|(asked_at, _)| asked_at.is_none_or(|at| now - at >= Duration::days(1)))
        .collect();
    due.sort_by_key(|(asked_at, _)| *asked_at);
    due.into_iter()
        .take(MAX_CHECK_IN_LOOKUPS)
        .map(|(_, id)| id.clone())
        .collect()
}

/// What reading the apps came to (`AppsReadOutcome`).
#[derive(Debug, Clone, Copy, Default)]
struct AppsRead {
    read: usize,
    waiting: usize,
    has_failed: bool,
    /// Whether the next read is worth making soon for those still waiting.
    may_carry_on: bool,
}

/// The connection, as a read needs it.
struct Connection {
    owner: Owner,
    name: String,
    provider: String,
    config: Option<Value>,
    secrets: Option<String>,
    state: PullState,
    previous: FleetSummary,
    created_at: Option<DateTime<Utc>>,
    last_successful_read_at: Option<DateTime<Utc>>,
}

/// What a read that ran found and left.
struct Finished {
    summary: FleetSummary,
    state: PullState,
    /// Whether the readings of every device in service are recorded.
    every_device: bool,
}

impl FleetReader<'_> {
    /// `run`: reads the connection once, in a job that ends at `deadline`. What went wrong is on
    /// the connection; an error here is a database that cannot even say what the connection is.
    pub async fn run(
        &self,
        connection_id: Uuid,
        now: DateTime<Utc>,
        deadline: &JobDeadline,
    ) -> Result<FleetOutcome, sqlx::Error> {
        let started = Instant::now();
        let Some(connection) = self.load(connection_id).await? else {
            return Ok(FleetOutcome::Skipped);
        };
        let interval = read_interval(connection.config.as_ref());
        if !is_telemetry_allowed(self.pool, self.env, connection.owner.project_id).await? {
            sqlx::query(
                r#"UPDATE "DeviceManagementConnection"
                   SET "lastPulledAt" = $2, "lastError" = $3, "nextPullAt" = $4, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .bind(now)
            .bind(NOT_IN_PLAN)
            .bind(now + Duration::days(1))
            .execute(self.pool)
            .await?;
            return Ok(FleetOutcome::Skipped);
        }
        let read = self.read(&connection, now, deadline).await;
        let is_listed = matches!(&read, Ok(read) if read.summary.is_device_list_complete);
        if deadline.has_passed() && !is_listed {
            let next = next_pull_at(now, interval, ReadStatus::Partial, None, false);
            sqlx::query(
                r#"UPDATE "DeviceManagementConnection" SET "nextPullAt" = $2, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .bind(next)
            .execute(self.pool)
            .await?;
            return Ok(FleetOutcome::Stopped);
        }
        let finish = |summary: &mut FleetSummary| {
            summary.duration_ms = started.elapsed().as_millis() as u64;
            summary.finished_at = iso(Utc::now());
        };
        let summary = match read {
            Ok(mut finished) => {
                let summary = &mut finished.summary;
                let every_device = finished.every_device;
                let went = if summary.status == ReadStatus::Partial {
                    ReadWent::Partial { every_device }
                } else {
                    ReadWent::Success { every_device }
                };
                self.record_reading(&connection, interval, went, now, summary)
                    .await;
                finish(summary);
                let next = next_pull_at(
                    now,
                    interval,
                    summary.status,
                    None,
                    summary.was_rate_limited,
                );
                self.record_success(&connection, now, next, &finished).await;
                finished.summary
            }
            Err(failure) => {
                let mut summary = connection.previous.clone();
                if summary.tenant.is_empty() {
                    summary.tenant = tenant_of(&connection.provider, connection.config.as_ref());
                }
                summary.failure_kind = Some(failure.kind);
                summary.was_rate_limited = failure.kind == FailureKind::RateLimited;
                let went =
                    ReadWent::Failed(failure_kind_word(failure.kind), failure.message.clone());
                self.record_reading(&connection, interval, went, now, &mut summary)
                    .await;
                finish(&mut summary);
                let next =
                    next_pull_at(now, interval, ReadStatus::Failed, Some(failure.kind), false);
                self.record_failure(&connection, now, next, &failure.message, &summary)
                    .await;
                summary
            }
        };
        Ok(FleetOutcome::Ran(Box::new(summary)))
    }

    async fn load(&self, connection_id: Uuid) -> Result<Option<Connection>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "projectId", "name", "provider", "config", "secrets", "pullState",
                 "lastPullResult", "createdAt", "lastSuccessfulPullAt"
               FROM "DeviceManagementConnection"
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND "isEnabled" = true"#,
        )
        .bind(connection_id)
        .fetch_optional(self.pool)
        .await?;
        row.map(|row| {
            let state: Option<Value> = row.try_get("pullState")?;
            let previous: Option<Value> = row.try_get("lastPullResult")?;
            Ok(Connection {
                owner: Owner {
                    project_id: row.try_get("projectId")?,
                    connection_id,
                },
                name: row.try_get("name")?,
                provider: row.try_get("provider")?,
                config: row.try_get("config")?,
                secrets: row.try_get("secrets")?,
                state: PullState::read(state.as_ref()),
                previous: FleetSummary::previous(previous.as_ref()),
                created_at: row.try_get("createdAt")?,
                last_successful_read_at: row.try_get("lastSuccessfulPullAt")?,
            })
        })
        .transpose()
    }

    async fn read(
        &self,
        connection: &Connection,
        now: DateTime<Utc>,
        deadline: &JobDeadline,
    ) -> Result<Finished, Failure> {
        let provider = Provider::read(&connection.provider);
        let did_not_complete = |reason: String| {
            Failure::new(
                FailureKind::Unavailable,
                format!("{} read did not complete: {reason}", provider.title()),
            )
        };
        let stopped = |stop: Stop| match stop {
            Stop::Failed(failure) => failure,
            Stop::BudgetSpent => Failure::new(
                FailureKind::Unavailable,
                format!(
                    "{} took longer to read than one read may take.",
                    provider.title()
                ),
            ),
        };
        let secrets =
            read_secrets(connection.secrets.as_deref(), self.env).map_err(did_not_complete)?;
        let settings = read_settings(&connection.provider, connection.config.as_ref(), &secrets)
            .map_err(|reason| did_not_complete(reason.to_string()))?;
        let tenant = settings.tenant.clone();
        let budget = Budget {
            longest_pause: self.longest_pause.unwrap_or(BUDGET.longest_pause),
            ..BUDGET
        };
        let mut session =
            Session::open(settings, Arc::clone(&self.transport), budget)?.within(deadline);
        let state = &connection.state;
        let mut fleet = session
            .read_fleet(state.check_in_since(now))
            .await
            .map_err(stopped)?;
        let of_database = |error: sqlx::Error| did_not_complete(error.to_string());
        let owner = connection.owner;
        let stored = load_devices(self.pool, owner).await.map_err(of_database)?;

        let mut check_ins: HashMap<String, DateTime<Utc>> = fleet
            .check_ins
            .iter()
            .map(|check_in| (check_in.device_id.clone(), check_in.at))
            .collect();
        let (lookups, is_cut_short) = self
            .look_up_check_ins(&mut session, &fleet, &stored, state, &mut check_ins, now)
            .await
            .map_err(stopped)?;
        let mut is_partial = is_cut_short || !fleet.is_device_list_complete;
        let mut warnings = std::mem::take(&mut fleet.warnings);
        if !read_batteries(&mut session, &mut fleet, &stored, &check_ins).await {
            warnings.push(BATTERIES_NOT_READ_WARNING.to_string());
        }

        let mut plan = plan_sync(&stored, &fleet, &check_ins, now);
        let purged: Vec<&StoredDevice> = stored
            .iter()
            .filter(|device| plan.purges.contains(&device.id))
            .collect();
        let kept = release_devices(self.pool, &purged)
            .await
            .map_err(of_database)?;
        // The next read lets go of their hosts.
        plan.purges.retain(|device| !kept.contains(device));
        apply_plan(self.pool, owner, &plan, now)
            .await
            .map_err(of_database)?;
        let devices = load_devices(self.pool, owner).await.map_err(of_database)?;

        let apps = self
            .read_apps(&mut session, owner, &fleet.enterprise_id, &devices, now)
            .await;
        if apps.has_failed {
            warnings.push(APPS_NOT_READ_WARNING.to_string());
        }
        is_partial |= apps.waiting > 0 && apps.may_carry_on;
        is_partial |= fleet.check_in_window_end.is_none();

        let matched_host_count = match record_hosts(self.pool, owner, provider, &devices, now).await
        {
            Ok(hosts) => hosts.matched as u64,
            Err(error) => {
                tracing::error!(
                    "Device management connection {}: its devices' hosts in Inventory could not be updated: {error}",
                    owner.connection_id
                );
                warnings.push(INVENTORY_NOT_RECORDED_WARNING.to_string());
                connection.previous.matched_host_count
            }
        };
        // Only a whole list says who has not checked in.
        let mut every_device = false;
        if let Some(as_of) = fleet
            .check_in_window_end
            .filter(|_| fleet.is_device_list_complete)
        {
            let recorded = match self.clickhouse {
                Some(clickhouse) => {
                    record_check_ins(self.pool, clickhouse, owner, provider, &devices, as_of).await
                }
                None => Err("this server has no telemetry store.".to_string()),
            };
            every_device = recorded.is_ok();
            if let Err(error) = recorded {
                tracing::error!(
                    "Device management connection {}: its devices' check-ins could not be recorded: {error}",
                    owner.connection_id
                );
                warnings.push(CHECK_INS_NOT_RECORDED_WARNING.to_string());
            }
        }
        let (online_count, offline_count) = count_statuses(provider, &fleet, &devices, now);
        let summary = FleetSummary {
            status: if is_partial {
                ReadStatus::Partial
            } else {
                ReadStatus::Success
            },
            tenant,
            role: fleet.role.clone(),
            device_count: fleet.devices.len() as u64,
            online_count,
            offline_count,
            added_count: plan.added_count() as u64,
            changed_count: plan.changed_count() as u64,
            removed_count: plan.removed_count() as u64,
            group_count: fleet.groups.len() as u64,
            matched_host_count,
            apps_read_device_count: apps.read as u64,
            apps_waiting_device_count: apps.waiting as u64,
            is_device_list_complete: fleet.is_device_list_complete,
            request_count: session.request_count() as u64,
            was_rate_limited: session.was_rate_limited(),
            warnings,
            failure_kind: None,
            duration_ms: 0,
            finished_at: String::new(),
        };
        Ok(Finished {
            summary,
            every_device,
            state: PullState {
                check_in_cursor: fleet.check_in_window_end.or(state.check_in_cursor),
                lookups,
            },
        })
    }

    /// Asks after the devices no check-in is known of, where the service can be asked. What was
    /// asked when, and whether the read's budget ended it.
    async fn look_up_check_ins(
        &self,
        session: &mut Session,
        fleet: &FleetRead,
        stored: &[StoredDevice],
        state: &PullState,
        check_ins: &mut HashMap<String, DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<(HashMap<String, DateTime<Utc>>, bool), Stop> {
        let listed: Vec<String> = fleet
            .devices
            .iter()
            .map(|device| device.id.clone())
            .collect();
        let mut lookups: HashMap<String, DateTime<Utc>> = listed
            .iter()
            .filter_map(|id| Some((id.clone(), *state.lookups.get(id)?)))
            .collect();
        if !session.reads_check_ins() {
            return Ok((lookups, false));
        }
        let due = {
            let known: HashSet<&str> = stored
                .iter()
                .filter(|device| device.last_check_in_at.is_some())
                .map(|device| device.provider_device_id.as_str())
                .chain(check_ins.keys().map(String::as_str))
                .collect();
            check_in_lookups(&listed, &known, &lookups, now)
        };
        for id in due {
            if !session.has_budget_for(1) {
                return Ok((lookups, true));
            }
            match session.read_check_in(&id).await {
                Ok(at) => {
                    lookups.insert(id.clone(), now);
                    if let Some(at) = at {
                        check_ins.insert(id, at);
                    }
                }
                Err(Stop::BudgetSpent) => return Ok((lookups, true)),
                Err(stop) => return Err(stop),
            }
        }
        Ok((lookups, false))
    }

    /// `readApps`: the apps of the devices not read for six hours, those read longest ago
    /// first. One device's failure is its own; a refused key or a busy service ends it.
    async fn read_apps(
        &self,
        session: &mut Session,
        owner: Owner,
        enterprise_id: &str,
        devices: &[StoredDevice],
        now: DateTime<Utc>,
    ) -> AppsRead {
        let mut due: Vec<&StoredDevice> = devices
            .iter()
            .filter(|device| device.removed_at.is_none())
            .filter(|device| session.reads_apps_of(device.platform()))
            .filter(|device| {
                device
                    .apps_read_at
                    .is_none_or(|at| now - at >= Duration::hours(6))
            })
            .collect();
        due.sort_by_key(|device| device.apps_read_at);
        let service_limit = session.max_app_devices();
        let limit = service_limit.map_or(MAX_APP_DEVICES_PER_READ, |limit| {
            limit.min(MAX_APP_DEVICES_PER_READ)
        });
        let mut outcome = AppsRead {
            may_carry_on: true,
            ..AppsRead::default()
        };
        for (attempted, device) in due.iter().enumerate() {
            if attempted >= limit {
                // Where the service says how many a read may ask, the rest wait their turn.
                outcome.may_carry_on = service_limit.is_none();
                break;
            }
            if !session.has_budget_for(2) {
                break;
            }
            let apps = match session
                .read_apps(enterprise_id, &device.provider_device_id)
                .await
            {
                Ok(apps) => apps,
                Err(Stop::BudgetSpent) => break,
                Err(Stop::Failed(failure)) => {
                    outcome.has_failed = true;
                    if matches!(
                        failure.kind,
                        FailureKind::Authentication
                            | FailureKind::Permission
                            | FailureKind::RateLimited
                    ) {
                        outcome.may_carry_on = failure.kind == FailureKind::RateLimited;
                        break;
                    }
                    tracing::debug!(
                        "Managed device {}: its apps could not be read: {}",
                        device.id,
                        failure.message
                    );
                    continue;
                }
            };
            match write_apps(self.pool, owner, device.id, &apps, now).await {
                Ok(()) => outcome.read += 1,
                Err(error) => {
                    outcome.has_failed = true;
                    tracing::error!(
                        "Managed device {}: its apps could not be recorded: {error}",
                        device.id
                    );
                }
            }
        }
        outcome.waiting = due.len() - outcome.read;
        outcome
    }

    /// `recordConnectionReading`: how the read went, for the connection's own alert.
    async fn record_reading(
        &self,
        connection: &Connection,
        interval_minutes: i64,
        went: ReadWent,
        now: DateTime<Utc>,
        summary: &mut FleetSummary,
    ) {
        let read = ReadConnection {
            owner: connection.owner,
            name: connection.name.clone(),
            provider: Provider::read(&connection.provider),
            interval_minutes,
            created_at: connection.created_at,
            last_successful_read_at: connection.last_successful_read_at,
        };
        let recorded = match self.clickhouse {
            Some(clickhouse) => {
                record_connection_reads(self.pool, clickhouse, &[(read, went)], now).await
            }
            None => Err("this server has no telemetry store.".to_string()),
        };
        if let Err(error) = recorded {
            tracing::error!(
                "Device management connection {}: how its read went could not be recorded for its alert: {error}",
                connection.owner.connection_id
            );
            summary
                .warnings
                .push(CONNECTION_READ_NOT_RECORDED_WARNING.to_string());
        }
    }

    async fn record_success(
        &self,
        connection: &Connection,
        now: DateTime<Utc>,
        next: DateTime<Utc>,
        finished: &Finished,
    ) {
        let recorded = sqlx::query(
            r#"UPDATE "DeviceManagementConnection"
               SET "lastPulledAt" = $2, "lastSuccessfulPullAt" = $2, "lastError" = NULL,
                 "lastPullResult" = $3, "pullState" = $4, "nextPullAt" = $5, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection.owner.connection_id)
        .bind(now)
        .bind(finished.summary.to_json())
        .bind(finished.state.to_json())
        .bind(next)
        .execute(self.pool)
        .await;
        not_recorded(connection, recorded);
    }

    async fn record_failure(
        &self,
        connection: &Connection,
        now: DateTime<Utc>,
        next: DateTime<Utc>,
        message: &str,
        summary: &FleetSummary,
    ) {
        let recorded = sqlx::query(
            r#"UPDATE "DeviceManagementConnection"
               SET "lastPulledAt" = $2, "lastError" = $3, "lastPullResult" = $4,
                 "nextPullAt" = $5, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection.owner.connection_id)
        .bind(now)
        .bind(message)
        .bind(summary.to_json())
        .bind(next)
        .execute(self.pool)
        .await;
        not_recorded(connection, recorded);
    }
}

fn not_recorded(
    connection: &Connection,
    recorded: Result<sqlx::postgres::PgQueryResult, sqlx::Error>,
) {
    if let Err(error) = recorded {
        tracing::error!(
            "Device management connection {}: the read's outcome could not be recorded: {error}",
            connection.owner.connection_id
        );
    }
}

/// How many of the listed devices are online and offline.
fn count_statuses(
    provider: Provider,
    fleet: &FleetRead,
    devices: &[StoredDevice],
    now: DateTime<Utc>,
) -> (u64, u64) {
    let last_check_ins: HashMap<&str, DateTime<Utc>> = devices
        .iter()
        .filter_map(|device| Some((&*device.provider_device_id, device.last_check_in_at?)))
        .collect();
    let (mut online, mut offline) = (0, 0);
    for device in &fleet.devices {
        match status_of(
            provider,
            device.platform,
            device.state,
            last_check_ins.get(device.id.as_str()).copied(),
            false,
            now,
        ) {
            Status::Online => online += 1,
            Status::Offline => offline += 1,
            _ => {}
        }
    }
    (online, offline)
}

/// `readBatteries`: the batteries the list does not tell, of the devices that checked in since
/// theirs was asked for, those asked longest ago first; the others keep the one they have.
/// Whether they could be read.
async fn read_batteries(
    session: &mut Session,
    fleet: &mut FleetRead,
    stored: &[StoredDevice],
    check_ins: &HashMap<String, DateTime<Utc>>,
) -> bool {
    let stored: HashMap<&str, &StoredDevice> = stored
        .iter()
        .map(|device| (device.provider_device_id.as_str(), device))
        .collect();
    let mut due: Vec<(Option<DateTime<Utc>>, usize, DateTime<Utc>)> = Vec::new();
    for (index, device) in fleet.devices.iter_mut().enumerate() {
        if !session.reads_battery_of(device.platform) {
            continue;
        }
        let known = stored.get(device.id.as_str());
        device.battery_level = known.and_then(|known| known.integer("batteryLevel"));
        let asked_at = known.and_then(|known| date(known.detail(BATTERY_READ_AT_CHECK_IN)));
        if let Some(at) = asked_at {
            device
                .details
                .insert(BATTERY_READ_AT_CHECK_IN.to_string(), json!(iso(at)));
        }
        if let Some(check_in) = check_ins.get(&device.id) {
            if asked_at.is_none_or(|at| at < *check_in) {
                due.push((asked_at, index, *check_in));
            }
        }
    }
    due.sort_by_key(|(asked_at, _, _)| *asked_at);
    for (_, index, check_in) in due.into_iter().take(MAX_BATTERY_LOOKUPS) {
        if !session.has_budget_for(1) {
            return true;
        }
        let Some(device) = fleet.devices.get_mut(index) else {
            continue;
        };
        match session.read_battery(&device.id).await {
            Ok(level) => {
                device.battery_level = level;
                device
                    .details
                    .insert(BATTERY_READ_AT_CHECK_IN.to_string(), json!(iso(check_in)));
            }
            Err(Stop::BudgetSpent) => return true,
            Err(Stop::Failed(failure)) if failure.status == Some(404) => {}
            Err(Stop::Failed(failure)) => {
                tracing::debug!(
                    "Managed device {}: its battery could not be read, and no other is asked this read: {}",
                    device.id,
                    failure.message
                );
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_965_600, 0).unwrap_or_default()
    }

    #[test]
    fn check_ins_are_read_from_where_the_last_read_stopped() {
        let since = |cursor: Option<DateTime<Utc>>| {
            let state = PullState {
                check_in_cursor: cursor,
                ..PullState::default()
            };
            now() - state.check_in_since(now())
        };
        assert_eq!(since(None), Duration::days(30));
        assert_eq!(
            since(Some(now() - Duration::hours(1))),
            Duration::minutes(65)
        );
        assert_eq!(since(Some(now() - Duration::days(90))), Duration::days(30));
        // A cursor yet to come is now.
        assert_eq!(since(Some(now() + Duration::days(1))), Duration::minutes(5));
    }

    #[test]
    fn a_device_never_seen_is_asked_after_once_a_day() {
        let listed: Vec<String> = ["seen", "new", "asked", "long ago"]
            .iter()
            .map(|id| id.to_string())
            .collect();
        let lookups = HashMap::from([
            ("asked".to_string(), now() - Duration::hours(1)),
            ("long ago".to_string(), now() - Duration::days(2)),
        ]);
        let due = check_in_lookups(&listed, &HashSet::from(["seen"]), &lookups, now());
        assert_eq!(due, vec!["new", "long ago"]);
    }

    #[test]
    fn the_state_is_kept_and_read_back() {
        let state = PullState {
            check_in_cursor: Some(now()),
            lookups: HashMap::from([("a".to_string(), now())]),
        };
        assert_eq!(PullState::read(Some(&state.to_json())), state);
        assert_eq!(PullState::default().to_json(), json!({}));
        assert_eq!(
            PullState::read(Some(
                &json!({ "checkInCursor": "soon", "checkInLookups": { "a": 5 } })
            )),
            PullState::default()
        );
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::device_management::transport::{Answer, Request, Unsent};
    use async_trait::async_trait;
    use parking_lot::Mutex;
    use std::collections::VecDeque;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[derive(Debug)]
    struct QueueTransport {
        responses: Mutex<VecDeque<Result<Answer, Unsent>>>,
    }

    impl QueueTransport {
        fn new(items: Vec<Result<Answer, Unsent>>) -> Arc<Self> {
            Arc::new(Self {
                responses: Mutex::new(items.into()),
            })
        }
    }

    #[async_trait]
    impl Transport for QueueTransport {
        async fn send(&self, _request: Request) -> Result<Answer, Unsent> {
            self.responses
                .lock()
                .pop_front()
                .unwrap_or_else(|| Ok(Answer::new(200, "{}".to_string())))
        }
    }

    #[tokio::test]
    async fn coverage_push_fleet_reader_intune_esper_and_errors_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let conn_intune = Uuid::new_v4();
        let conn_esper = Uuid::new_v4();
        let conn_bad = Uuid::new_v4();
        let sfx = pid.simple().to_string();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'MdmCo', $2, 1)"#)
            .bind(pid).bind(format!("mdm-{sfx}")).execute(&pool).await?;

        let intune_cfg = json!({"tenant": "contoso.onmicrosoft.com", "clientId": "11111111-1111-1111-1111-111111111111", "pollingIntervalMinutes": 15});
        let intune_sec = json!({"clientSecret": "super-secret-value-12345"}).to_string();
        sqlx::query(
            r#"INSERT INTO "DeviceManagementConnection"
               ("_id", "projectId", "name", "provider", "isEnabled", "config", "secrets", "version")
               VALUES ($1, $2, 'Intune', 'intune', TRUE, $3, $4, 1)"#,
        )
        .bind(conn_intune)
        .bind(pid)
        .bind(&intune_cfg)
        .bind(&intune_sec)
        .execute(&pool)
        .await?;

        let esper_cfg = json!({"tenant": "acme", "pollingIntervalMinutes": 15});
        let esper_sec = json!({"apiKey": "esper-api-key-0123456789abcdef"}).to_string();
        sqlx::query(
            r#"INSERT INTO "DeviceManagementConnection"
               ("_id", "projectId", "name", "provider", "isEnabled", "config", "secrets", "version")
               VALUES ($1, $2, 'Esper', 'esper', TRUE, $3, $4, 1)"#,
        )
        .bind(conn_esper)
        .bind(pid)
        .bind(&esper_cfg)
        .bind(&esper_sec)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "DeviceManagementConnection"
               ("_id", "projectId", "name", "provider", "isEnabled", "config", "secrets", "version")
               VALUES ($1, $2, 'Bad', 'intune', TRUE, '{}'::jsonb, '{}', 1)"#,
        )
        .bind(conn_bad)
        .bind(pid)
        .execute(&pool)
        .await?;

        let mut env = EnvSource::new();
        env.set("ENCRYPTION_SECRET", "test-secret-0123456789");
        let now = Utc::now();

        // 1. Missing connection -> Skipped
        let empty_reader = FleetReader {
            pool: &pool,
            clickhouse: None,
            env: &env,
            transport: QueueTransport::new(vec![]),
            longest_pause: Some(StdDuration::from_millis(1)),
        };
        assert_eq!(
            empty_reader
                .run(Uuid::new_v4(), now, &JobDeadline::none())
                .await?,
            FleetOutcome::Skipped
        );

        // 2. Bad settings connection -> Ran with failure summary recorded
        let bad_out = empty_reader
            .run(conn_bad, now, &JobDeadline::none())
            .await?;
        assert!(matches!(bad_out, FleetOutcome::Ran(s) if s.failure_kind.is_some()));

        // 3. Intune full run: token -> managedDevices (iOS + Android, with lastSyncDateTime) -> battery (88%) -> battery 404 -> apps (success + 500 error)
        let synced = (now - Duration::minutes(10)).to_rfc3339();
        let intune_transport = QueueTransport::new(vec![
            Ok(Answer::new(200, json!({"access_token": "tok", "expires_in": 3600}).to_string())),
            Ok(Answer::new(
                200,
                json!({
                    "value": [
                        {"id": "ios-1", "deviceName": "iPhone 15", "operatingSystem": "iOS", "lastSyncDateTime": synced},
                        {"id": "ios-2", "deviceName": "iPad Pro", "operatingSystem": "iOS", "lastSyncDateTime": synced},
                        {"id": "and-1", "deviceName": "Pixel", "operatingSystem": "Android", "lastSyncDateTime": synced}
                    ]
                })
                .to_string(),
            )),
            // Batteries for ios-1 (88) and ios-2 (404)
            Ok(Answer::new(200, json!({"hardwareInformation": {"batteryLevelPercentage": 88}}).to_string())),
            Ok(Answer::new(404, json!({"error": {"message": "not found"}}).to_string())),
            // Apps for ios-1 (ok), ios-2 (500 non-fatal), and-1 (401 auth stops apps)
            Ok(Answer::new(200, json!({"detectedApps": [{"displayName": "Slack", "version": "1.0"}]}).to_string())),
            Ok(Answer::new(500, json!({"error": {"message": "server err"}}).to_string())),
            Ok(Answer::new(401, json!({"error": {"message": "denied"}}).to_string())),
        ]);
        let intune_reader = FleetReader {
            pool: &pool,
            clickhouse: None,
            env: &env,
            transport: intune_transport,
            longest_pause: Some(StdDuration::from_millis(1)),
        };
        let intune_out = intune_reader
            .run(conn_intune, now, &JobDeadline::none())
            .await?;
        assert!(
            matches!(intune_out, FleetOutcome::Ran(s) if s.device_count == 3 && s.apps_read_device_count == 1)
        );

        // 4. Intune second run with battery non-404 error (500) -> adds BATTERIES_NOT_READ_WARNING
        let later = now + Duration::minutes(5);
        let synced2 = (later - Duration::minutes(1)).to_rfc3339();
        let intune_bat_err = FleetReader {
            pool: &pool,
            clickhouse: None,
            env: &env,
            transport: QueueTransport::new(vec![
                Ok(Answer::new(200, json!({"access_token": "tok2", "expires_in": 3600}).to_string())),
                Ok(Answer::new(
                    200,
                    json!({"value": [{"id": "ios-1", "deviceName": "iPhone 15", "operatingSystem": "iOS", "lastSyncDateTime": synced2}]}).to_string(),
                )),
                Ok(Answer::new(403, json!({"error": {"message": "forbidden"}}).to_string())),
                Ok(Answer::new(403, json!({"error": {"message": "forbidden"}}).to_string())),
            ]),
            longest_pause: Some(StdDuration::from_millis(1)),
        };
        let out_bat = intune_bat_err
            .run(conn_intune, later, &JobDeadline::none())
            .await?;
        assert!(
            matches!(out_bat, FleetOutcome::Ran(s) if s.warnings.iter().any(|w| w.contains("battery")))
        );

        // 5. Esper full run: exercises look_up_check_ins (device without heartbeat) & read_apps (Android)
        let esper_transport = QueueTransport::new(vec![
            // /user_info/ enterprise lookup
            Ok(Answer::new(
                200,
                json!({"content": {"profile": {"enterprise": "1a2b3c4d-0000-1111", "role": "Admin"}}}).to_string(),
            )),
            // devices list
            Ok(Answer::new(
                200,
                json!({"content": {"results": [{"id": "11112222-3333-4444", "device_name": "kiosk-1", "platform": "ANDROID", "status": 1}]}}).to_string(),
            )),
            // groups list
            Ok(Answer::new(200, json!({"content": {"results": [{"id": "grp-1", "name": "Lobby"}]}}).to_string())),
            // telemetry/events (empty -> triggers look_up_check_ins for 11112222-3333-4444!)
            Ok(Answer::new(200, json!({"content": {"results": []}}).to_string())),
            // read_check_in for 11112222-3333-4444
            Ok(Answer::new(200, json!({"content": {"results": [{"timestamp": synced}]}}).to_string())),
            // read_apps for 11112222-3333-4444
            Ok(Answer::new(200, json!({"content": {"results": [{"app_name": "Kiosk", "version_name": "2.0", "package_name": "com.kiosk"}]}}).to_string())),
        ]);
        let esper_reader = FleetReader {
            pool: &pool,
            clickhouse: None,
            env: &env,
            transport: esper_transport,
            longest_pause: Some(StdDuration::from_millis(1)),
        };
        let esper_out = esper_reader
            .run(conn_esper, now, &JobDeadline::none())
            .await?;
        assert!(matches!(esper_out, FleetOutcome::Ran(_)));

        // 6. DISABLE_TELEMETRY_INGESTION=true -> Skipped and updates connection with NOT_IN_PLAN
        let mut gated_env = env.clone();
        gated_env.set("DISABLE_TELEMETRY_INGESTION", "true");
        let gated_reader = FleetReader {
            pool: &pool,
            clickhouse: None,
            env: &gated_env,
            transport: QueueTransport::new(vec![]),
            longest_pause: Some(StdDuration::from_millis(1)),
        };
        assert!(matches!(
            gated_reader
                .run(conn_esper, now, &JobDeadline::none())
                .await?,
            FleetOutcome::Skipped
        ));
        let last_err: Option<String> = sqlx::query_scalar(
            r#"SELECT "lastError" FROM "DeviceManagementConnection" WHERE "_id" = $1"#,
        )
        .bind(conn_esper)
        .fetch_one(&pool)
        .await?;
        assert_eq!(last_err.as_deref(), Some(NOT_IN_PLAN));

        Ok(())
    }
}
