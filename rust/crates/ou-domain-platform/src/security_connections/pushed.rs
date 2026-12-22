//! The alerts a product sends through its connection (`PushedConnectionAlerts.ts`, #11158).
//!
//! CrowdSec's http notification plugin and NeuVector's webhook post their alerts to the security
//! event ingest with the project's ingestion key, and name the connection they belong to. Such
//! alerts are what a poll of a polled product imports, and are kept as one's are:
//!
//! - stored once: an alert sent again (a profile that notifies twice, `cscli notifications
//!   reinject`) is found by its id and dropped, as a re-read is;
//! - attributed to the connection, so its View events opens them;
//! - checked against the project's real-time detection rules;
//! - and opening cases: each of the product's own detections at or above the connection's Open
//!   Cases From opens one, or joins the open case about the same host, user or address
//!   ([`record_alerts`]) - not a person's decision, a test, or OneUptime's own ban coming back,
//!   which are no detection of the product's.
//!
//! - and a vulnerability or compliance finding (a NeuVector CVE scan report) adds to the risk of
//!   what it is about, without a case of its own;
//! - and a decision CrowdSec took on one of the project's own addresses (`CrowdSecOwnAddressBans`)
//!   is stamped on its finding before storing, opens a High-severity case regardless of the
//!   connection's Open Cases From, and emails the project's security owners.
//!
//! A connection that is not enabled keeps its alerts as events, and opens no case from them.

use super::cases::{record_alerts, record_risk};
use super::connection::Connection;
use super::crowdsec_own_address::record_own_address_bans;
use super::poller::store_new_events;
use super::SecurityConnections;
use ou_security::connector_normalizers::{crowdsec, neuvector};
use ou_security::event_normalizer::SecurityEventFormat;
use ou_security::normalized_event::NormalizedEvent;
use ou_security_connectors::Provider;
use ou_security_rules::real_time;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How long a connection a request names is remembered, so a busy sender is not a read per request
/// (`PUSHED_CONNECTION_CACHE_TTL_MS`).
pub const PUSHED_CONNECTION_CACHE_TTL: Duration = Duration::from_secs(60);
/// The most connections remembered at once.
const MAX_CACHED_CONNECTIONS: usize = 10_000;

/// What a request whose connection is no connection's id is told.
pub const NOT_A_CONNECTION_ID: &str = "The connection this request names is not a connection's ID. Copy the address from the connection's Send alerts, under Security Events > Connections.";
/// What a request whose connection is none of the project's, or a polled product's, is told.
pub const NO_CONNECTION_RECEIVES_ALERTS: &str = "This project has no connection of that ID that receives alerts. Copy the address from the connection's Send alerts, under Security Events > Connections.";

/// The project's connection a request named, of a product that sends its alerts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushedConnection {
    /// Its id.
    pub id: Uuid,
    /// Its product.
    pub provider: Provider,
}

impl PushedConnection {
    /// The format its product sends its alerts in, read when a request names none.
    pub fn format(&self) -> Option<SecurityEventFormat> {
        match self.provider {
            Provider::CrowdSec => Some(SecurityEventFormat::CrowdSec),
            Provider::NeuVector => Some(SecurityEventFormat::NeuVector),
            _ => None,
        }
    }
}

/// What a batch came to (`PushedAlertsResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PushedAlertsResult {
    /// The alerts the batch held.
    pub received: usize,
    /// Those stored before, or carried twice.
    pub duplicates: usize,
    /// The product's detections among those stored: what may open a case.
    pub detections: usize,
    /// Decisions CrowdSec took on the project's own addresses (#11519).
    pub own_address_bans: usize,
    /// The rows stored.
    pub rows: Vec<Value>,
}

type Cached = (Instant, Option<PushedConnection>);

/// The connections requests named, by project and id, as they were read.
static CONNECTIONS: LazyLock<Mutex<HashMap<String, Cached>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Forgets the connections requests named (`clearCache`): a test that changes one does not wait
/// for the minute to pass.
pub fn forget_pushed_connections() {
    CONNECTIONS.lock().clear();
}

/// Whether `event` is one of the product's own detections, of what a connection receives: what
/// may open a case (`isDetectionOf`).
fn is_detection_of(provider: Provider, event: &NormalizedEvent) -> bool {
    match provider {
        Provider::CrowdSec => crowdsec::is_detection(event),
        Provider::NeuVector => neuvector::is_detection(event),
        _ => true,
    }
}

impl SecurityConnections {
    /// The project's connection a request names: one of a product that sends its alerts
    /// (`PushedConnectionAlerts.findConnection`). `Ok(Err(..))` says what to do when the id is no
    /// id, or names no such connection of the project's; a connection is read once a minute,
    /// however many requests name it.
    ///
    /// # Errors
    ///
    /// When PostgreSQL cannot be read.
    pub async fn find_pushed_connection(
        &self,
        project_id: Uuid,
        connection_id: &str,
    ) -> Result<Result<PushedConnection, &'static str>, String> {
        let Ok(id) = Uuid::parse_str(connection_id.trim()) else {
            return Ok(Err(NOT_A_CONNECTION_ID));
        };
        let key = format!("{project_id}:{id}");
        let cached = CONNECTIONS
            .lock()
            .get(&key)
            .filter(|(read_at, _)| read_at.elapsed() < PUSHED_CONNECTION_CACHE_TTL)
            .map(|(_, connection)| *connection);
        let connection = match cached {
            Some(connection) => connection,
            None => {
                let connection = Connection::read(&self.deps.service, id)
                    .await?
                    .filter(|connection| connection.project_id == project_id)
                    .and_then(|connection| {
                        connection.provider.map(|provider| PushedConnection {
                            id: connection.id,
                            provider,
                        })
                    });
                let mut connections = CONNECTIONS.lock();
                if connections.len() >= MAX_CACHED_CONNECTIONS {
                    connections
                        .retain(|_, (read_at, _)| read_at.elapsed() < PUSHED_CONNECTION_CACHE_TTL);
                }
                connections.insert(key, (Instant::now(), connection));
                connection
            }
        };
        Ok(connection
            .filter(|connection| connection.provider.definition().alerts_are_pushed())
            .ok_or(NO_CONNECTION_RECEIVES_ALERTS))
    }

    /// Keeps `events`, sent through the connection `connection_id`, as a poll keeps a polled
    /// product's (`PushedConnectionAlerts.receive`): each once, as the connection's, screened by the
    /// real-time rules, its product's detections opening its cases while it is enabled, and the
    /// time the last of them arrived noted on it.
    ///
    /// # Errors
    ///
    /// When the connection cannot be read or the events cannot be stored: the sender sends them
    /// again. What is stored already is never undone by what follows.
    pub async fn receive_pushed_alerts(
        &self,
        project_id: Uuid,
        connection_id: Uuid,
        events: Vec<NormalizedEvent>,
    ) -> Result<PushedAlertsResult, String> {
        let mut result = PushedAlertsResult {
            received: events.len(),
            ..PushedAlertsResult::default()
        };
        if events.is_empty() {
            return Ok(result);
        }
        let Some(connection) = Connection::read(&self.deps.service, connection_id)
            .await?
            .filter(|connection| connection.project_id == project_id)
        else {
            return Ok(result);
        };
        let Some(provider) = connection.provider else {
            return Ok(result);
        };
        let definition = provider.definition();

        // Each alert once, however often the batch carries it.
        let mut seen: HashSet<String> = HashSet::new();
        let unique: Vec<NormalizedEvent> = events
            .into_iter()
            .filter(|event| seen.insert(event.event_uid.clone()))
            .collect();
        let clickhouse = self
            .deps
            .clickhouse
            .as_ref()
            .ok_or_else(|| "The analytics database is not reachable.".to_string())?;
        let stored = store_new_events(self, &connection, definition, clickhouse, unique)
            .await
            .map_err(|error| error.message())?;
        result.duplicates = result.received - stored.fresh.len();
        if stored.fresh.is_empty() {
            return Ok(result);
        }

        // Judged by the project's real-time rules a few seconds from now, once they can be read.
        real_time::screen(&self.deps.pool, project_id, &stored.rows).await;

        // First, so the own-address case opens under its own title, whatever the connection's
        // Open Cases From: everyone behind the address is cut off.
        result.own_address_bans = stored.own_address_bans.len();
        if !stored.own_address_bans.is_empty() && connection.is_enabled {
            record_own_address_bans(
                self,
                project_id,
                &connection,
                &stored.own_address_bans,
                &stored.rows,
            )
            .await;
        }

        let (detections, detection_rows): (Vec<NormalizedEvent>, Vec<Value>) = stored
            .fresh
            .iter()
            .zip(&stored.rows)
            .filter(|(event, _)| is_detection_of(provider, event))
            .map(|(event, row)| (event.clone(), row.clone()))
            .unzip();
        result.detections = detections.len();
        if !detections.is_empty() && connection.is_enabled {
            record_alerts(self, &connection, definition, &detections, &detection_rows).await;
        }
        // Vulnerability and compliance findings (a NeuVector CVE scan report) open no case of their
        // own, but add to the risk of what they are about, so CVE risk combines with runtime
        // detections (`RISK_ONLY_FINDING_CLASS_UIDS`).
        let risk_only: Vec<NormalizedEvent> = stored
            .fresh
            .iter()
            .filter(|event| {
                [2002, 2003].contains(&event.class_uid) && !is_detection_of(provider, event)
            })
            .cloned()
            .collect();
        if !risk_only.is_empty() && connection.is_enabled {
            record_risk(self, &connection, definition, &risk_only).await;
        }

        // When the last of them arrived; the alerts are kept whether or not it can be noted.
        if let Err(error) = sqlx::query(
            r#"UPDATE "SecurityEventConnection"
               SET "lastEventIngestedAt" = NOW(), "updatedAt" = NOW() WHERE "_id" = $1"#,
        )
        .bind(connection.id)
        .execute(&self.deps.pool)
        .await
        {
            tracing::warn!(connection_id = %connection.id, error = %error, "PushedConnectionAlerts: could not note when the connection last received an alert");
        }
        result.rows = stored.rows;
        Ok(result)
    }
}
