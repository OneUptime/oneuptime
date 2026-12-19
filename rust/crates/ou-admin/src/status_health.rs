//! OneUptime Health, for monitors outside the installation, `GET
//! /status/health` (#12838, `App/API/StatusHealth.ts`).
//!
//! An uptime monitor watches this to be told when OneUptime itself needs
//! attention: `200 { status: "ok" }` while OneUptime Health finds nothing to
//! fix, and `503` with `degraded` while it does, or `unknown` when it could
//! not be read in time. It takes no token and says nothing more: the
//! findings themselves stay behind the Admin Dashboard's login. Working them
//! out reads every datastore, so the answer is kept a minute, and the
//! requests that come in while it is worked out wait for the same one.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;

use crate::clock::Clock;
use crate::AdminState;

/// What the route answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StatusHealth {
    /// Nothing to fix.
    Ok,
    /// Something to fix.
    Degraded,
    /// Not read in time, or not read at all.
    Unknown,
}

impl StatusHealth {
    /// How the answer names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Degraded => "degraded",
            Self::Unknown => "unknown",
        }
    }
}

/// How long an answer is kept.
pub const STATUS_HEALTH_CACHE_MS: u64 = 60 * 1000;

/// How long working one out may take: longer, and it is unknown.
pub const STATUS_HEALTH_TIMEOUT_MS: u64 = 30 * 1000;

/// How much a finding of OneUptime Health asks of its reader
/// (`InstallationHealthLevel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallationHealthLevel {
    /// Something to fix.
    Fix,
    /// Something to look at.
    Warn,
    /// Worth knowing, nothing to fix.
    Info,
}

impl InstallationHealthLevel {
    /// Where a finding of this level is listed (`worstFirst`): what to fix first, then what is
    /// worth a look, and what is only worth knowing last.
    pub fn rank(self) -> u8 {
        match self {
            Self::Fix => 0,
            Self::Warn => 1,
            Self::Info => 2,
        }
    }
}

/// A finding of OneUptime Health, as far as this route reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationHealthFinding {
    /// What it is about: an `InstallationHealthFindingId`.
    pub id: String,
    /// How much it asks.
    pub level: InstallationHealthLevel,
}

/// Degraded while anything is to fix (`judgeStatusHealth`).
pub fn judge_status_health(findings: &[InstallationHealthFinding]) -> StatusHealth {
    if findings
        .iter()
        .any(|finding| finding.level == InstallationHealthLevel::Fix)
    {
        StatusHealth::Degraded
    } else {
        StatusHealth::Ok
    }
}

/// What OneUptime Health finds, as its page reads it
/// (`InstallationHealthUtil.evaluate(await getInstallationHealthFacts())`).
#[async_trait]
pub trait InstallationHealthFindings: Send + Sync + std::fmt::Debug {
    /// The findings, or why they could not be read.
    async fn findings(&self) -> Result<Vec<InstallationHealthFinding>, String>;
}

/// Why the findings are not read: this release does not work them out yet.
pub const FINDINGS_NOT_READ_HERE: &str =
    "OneUptime Health's findings are not worked out by this release of the app yet.";

/// The answer kept a minute, and worked out once however many ask for it at
/// once (`StatusHealthReader`). Never fails.
#[derive(Debug)]
pub struct StatusHealthReader {
    read: Option<Arc<dyn InstallationHealthFindings>>,
    timeout: Duration,
    clock: Clock,
    kept: Mutex<Option<(StatusHealth, u64)>>,
    working: Mutex<Option<Arc<OnceCell<StatusHealth>>>>,
}

impl StatusHealthReader {
    /// A reader of `read`'s findings, which may take `timeout` at most. With
    /// no findings to read, the answer is unknown.
    pub fn new(
        read: Option<Arc<dyn InstallationHealthFindings>>,
        timeout: Duration,
        clock: Clock,
    ) -> Self {
        Self {
            read,
            timeout,
            clock,
            kept: Mutex::new(None),
            working: Mutex::new(None),
        }
    }

    /// The answer: the one kept, while it is a minute old at most.
    pub async fn status(&self) -> StatusHealth {
        let now = self.clock.now_ms();
        let kept = self
            .kept
            .lock()
            .filter(|(_, at)| now.saturating_sub(*at) < STATUS_HEALTH_CACHE_MS);
        if let Some((status, _)) = kept {
            return status;
        }
        let working = Arc::clone(self.working.lock().get_or_insert_with(Arc::default));
        let status = *working.get_or_init(|| self.work_out()).await;
        let mut current = self.working.lock();
        if current
            .as_ref()
            .is_some_and(|cell| Arc::ptr_eq(cell, &working))
        {
            *current = None;
        }
        status
    }

    async fn work_out(&self) -> StatusHealth {
        let read = async {
            match &self.read {
                Some(read) => read.findings().await,
                None => Err(FINDINGS_NOT_READ_HERE.to_string()),
            }
        };
        let status = match tokio::time::timeout(self.timeout, read).await {
            Ok(Ok(findings)) => judge_status_health(&findings),
            Ok(Err(err)) => {
                tracing::error!(
                    "GET /status/health: OneUptime Health could not be read, so it answers unknown."
                );
                tracing::error!("{err}");
                StatusHealth::Unknown
            }
            Err(_) => {
                tracing::warn!(
                    "GET /status/health: OneUptime Health was not read in time, so it answers unknown."
                );
                StatusHealth::Unknown
            }
        };
        *self.kept.lock() = Some((status, self.clock.now_ms()));
        status
    }
}

/// Whether a request asks for CSV (`?output-type=csv`), as
/// `Response.sendJsonObjectResponse` reads it.
fn wants_csv(query: Option<&str>) -> bool {
    let values: Vec<_> = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .filter(|(name, _)| name == "output-type")
        .collect();
    matches!(values.as_slice(), [(_, value)] if value == "csv")
}

fn status_health_answer(status: StatusHealth, csv: bool) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if csv {
        // `JsonToCsv` of the one object, with the headers of a CSV download.
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/csv; charset=utf-8"),
        );
        headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment; filename=\"export.csv\""),
        );
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("sandbox; default-src 'none'; frame-ancestors 'none'"),
        );
        let body = format!("\"status\"\n\"{}\"", status.as_str());
        return (StatusCode::OK, headers, body).into_response();
    }
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    let code = if status == StatusHealth::Ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let body = serde_json::json!({ "status": status }).to_string();
    (code, headers, body).into_response()
}

/// `GET /status/health`.
pub(crate) async fn handle(State(state): State<AdminState>, request: Request) -> Response {
    let status = state.status_health.status().await;
    status_health_answer(status, wants_csv(request.uri().query()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(level: InstallationHealthLevel) -> InstallationHealthFinding {
        InstallationHealthFinding {
            id: "x".to_string(),
            level,
        }
    }

    #[test]
    fn degraded_while_anything_is_to_fix() {
        assert_eq!(judge_status_health(&[]), StatusHealth::Ok);
        assert_eq!(
            judge_status_health(&[
                finding(InstallationHealthLevel::Warn),
                finding(InstallationHealthLevel::Info)
            ]),
            StatusHealth::Ok
        );
        assert_eq!(
            judge_status_health(&[
                finding(InstallationHealthLevel::Warn),
                finding(InstallationHealthLevel::Fix)
            ]),
            StatusHealth::Degraded
        );
    }

    #[test]
    fn names_each_answer_as_the_route_does() {
        assert_eq!(
            [
                StatusHealth::Ok,
                StatusHealth::Degraded,
                StatusHealth::Unknown
            ]
            .map(StatusHealth::as_str),
            ["ok", "degraded", "unknown"]
        );
    }

    #[test]
    fn csv_only_for_the_one_output_type() {
        assert!(wants_csv(Some("output-type=csv")));
        assert!(!wants_csv(Some("output-type=csv&output-type=csv")));
        assert!(!wants_csv(Some("output-type=json")));
        assert!(!wants_csv(None));
    }
}
