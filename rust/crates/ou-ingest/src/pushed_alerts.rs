//! The alerts a product sends through its connection (`PushedConnectionAlerts.ts`,
//! `SecurityEventsIngestService.ts`, #11158).
//!
//! CrowdSec's http notification plugin and NeuVector's webhook post their alerts to the security
//! event ingest with the project's ingestion key, which says whose they are, and name the
//! connection they belong to: `?connection=<id>`, or the `x-oneuptime-security-connection` header.
//! A request whose connection is no connection of the project's that receives alerts is refused,
//! saying where to copy the address from - the sender reads why in its own log. The alerts of one
//! that is are handed to the app's security connections, which keep them as a poll keeps a polled
//! product's: stored once, as the connection's, screened by the real-time rules, and its product's
//! detections opening its cases.

use async_trait::async_trait;
use axum::http::HeaderMap;
use ou_security::event_normalizer::SecurityEventFormat;
use ou_security::normalized_event::NormalizedEvent;
use serde_json::Value;
use uuid::Uuid;

/// The query parameter a request names its connection with (`PUSHED_CONNECTION_QUERY_PARAM`).
pub const PUSHED_CONNECTION_QUERY_PARAM: &str = "connection";
/// The header a request names its connection with (`PUSHED_CONNECTION_HEADER`).
pub const PUSHED_CONNECTION_HEADER: &str = "x-oneuptime-security-connection";

/// The connection a request names, as the app found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushedConnection {
    /// Its id.
    pub id: Uuid,
    /// The format its product sends its alerts in, read when the request names none.
    pub format: Option<SecurityEventFormat>,
}

/// Why the connection a request names was not found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushedConnectionRefusal {
    /// It is no id, or names no connection of the project's that receives alerts: what to do
    /// (400).
    Refused(String),
    /// The connections could not be read (503).
    Unavailable(String),
}

/// What the app kept of a batch.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PushedAlertsStored {
    /// The rows it stored: what the batch counts toward the project's budget.
    pub rows: Vec<Value>,
}

/// What a request that names one of the project's connections hands its alerts to: the app's
/// security connections.
#[async_trait]
pub trait PushedConnectionAlerts: Send + Sync + std::fmt::Debug {
    /// The project's connection `connection_id` names, of a product that sends its alerts
    /// (`PushedConnectionAlerts.findConnection`).
    async fn find_connection(
        &self,
        project_id: Uuid,
        connection_id: &str,
    ) -> Result<PushedConnection, PushedConnectionRefusal>;

    /// Keeps `events` as the connection's (`PushedConnectionAlerts.receive`). `Err` when they
    /// could not be stored: the sender sends them again.
    async fn receive(
        &self,
        project_id: Uuid,
        connection: &PushedConnection,
        events: Vec<NormalizedEvent>,
    ) -> Result<PushedAlertsStored, String>;
}

/// The connection a request's alerts belong to: `?connection=`, or the header; empty for none
/// (`getRequestedConnectionId`). A query that says something wins, as JavaScript's `||` picks it.
pub fn requested_connection_id<'a>(query: Option<&'a str>, headers: &'a HeaderMap) -> &'a str {
    query
        .filter(|id| !id.is_empty())
        .or_else(|| {
            headers
                .get(PUSHED_CONNECTION_HEADER)
                .and_then(|value| value.to_str().ok())
                .filter(|id| !id.is_empty())
        })
        .unwrap_or("")
        .trim()
}
