//! Data Security's store response actions (`POST /api/data-store/:id/response-actions`,
//! `POST /api/data-store/:id/respond`) and telemetry issue containment reader
//! (`POST /api/data-security-issue/:id/containment`).

pub mod actions;
pub mod aws;
pub mod azure;
pub mod containment;
pub mod gcp;
pub mod routes;
pub mod service;

use serde::{Deserialize, Serialize};

/// What a store in a cloud is told on a server that has no client for the clouds.
pub(crate) const NO_CLOUDS_ON_THIS_SERVER: &str =
    "Cloud connections are not configured on this server.";

/// What a cloud response action changed, or that the store was already closed
/// (`DataSecurityResponseOutcome` / `DataSecurityResponseResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseOutcome {
    /// True if configuration in the cloud was changed; false if already in the desired state.
    pub changed: bool,
    /// Human-readable summary sentence for the response, feed, and issue timeline.
    pub summary: String,
}
