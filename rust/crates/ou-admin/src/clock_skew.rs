//! The clocks OneUptime compares times by, as OneUptime Health judges them
//! (#14399): the check `clocks`, as the Node release made it (`ClockSkew.ts`,
//! `ClockReadings.ts`).
//!
//! The app that checks reads the clock of each datastore that answers, beside
//! its own. OneUptime compares the times both write - when a monitor is due,
//! when a probe last reported, when telemetry arrived - so clocks that
//! disagree make probes look late or offline, and charts miss data.
//!
//! A reading is right to within half of the time it took, so only what it
//! proves counts: a slow read never makes clocks that agree look apart. Past
//! two seconds a pair is worth a look, past thirty something to fix. A clock
//! that does not answer within a second is not compared.

use std::fmt::Display;
use std::future::Future;
use std::time::{Duration, Instant};

use chrono::Utc;
use ou_cache::CacheBackend;
use ou_config::setup::InstallKind;
use ou_db_ch::ClickHouseClient;
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;

use crate::health_catalogue::{catalogue, finding, length_of_time, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check's `InstallationHealthCheck`.
pub const CLOCKS_CHECK: &str = "clocks";

/// Clocks further apart than this are worth a look; than the other,
/// something to fix (`CLOCK_SKEW_WARN_MS`, `CLOCK_SKEW_FIX_MS`).
const WARN_MS: f64 = 2_000.0;
const FIX_MS: f64 = 30_000.0;

/// A read given up after this would say too little
/// (`CLOCK_READ_TIMEOUT_MS`).
const READ_TIMEOUT: Duration = Duration::from_secs(1);

/// A clock read beside this app's (`ClockSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockSource {
    /// PostgreSQL's.
    Postgres,
    /// ClickHouse's.
    Clickhouse,
    /// Valkey's.
    Valkey,
}

impl ClockSource {
    /// As a finding names it (`CLOCK_SOURCE_NAMES`).
    pub fn name(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::Clickhouse => "ClickHouse",
            Self::Valkey => "Valkey",
        }
    }
}

/// One datastore's clock against this app's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockReading {
    /// Whose clock.
    pub source: ClockSource,
    /// It less this app's, at the same moment: below zero when this app's is ahead.
    pub offset_ms: f64,
    /// How long the read took: the offset is right to within half of it.
    pub round_trip_ms: f64,
}

impl ClockReading {
    /// How far apart the reading proves the two clocks are.
    fn proven_ms(&self) -> f64 {
        (self.offset_ms.abs() - self.round_trip_ms / 2.0).max(0.0)
    }
}

/// Reads `source`'s clock, in milliseconds since the epoch; `None` when it
/// did not tell its time, which is logged.
async fn read_clock<E: Display>(
    source: ClockSource,
    read: impl Future<Output = Result<f64, E>>,
) -> Option<ClockReading> {
    let sent_at_ms = Utc::now().timestamp_micros() as f64 / 1000.0;
    let started = Instant::now();
    let answer = tokio::time::timeout(READ_TIMEOUT, read).await;
    let round_trip_ms = started.elapsed().as_secs_f64() * 1000.0;
    match answer {
        Ok(Ok(theirs)) => Some(ClockReading {
            source,
            offset_ms: (theirs - (sent_at_ms + round_trip_ms / 2.0)).round(),
            round_trip_ms,
        }),
        Ok(Err(err)) => {
            tracing::warn!(
                "AdminHealth: could not read {}'s clock, so it is not compared: {err}",
                source.name()
            );
            None
        }
        Err(_) => {
            tracing::warn!(
                "AdminHealth: {} did not tell its time within a second, so its clock is not compared.",
                source.name()
            );
            None
        }
    }
}

#[derive(Deserialize)]
struct ClickHouseClock {
    ms: Value,
}

/// Reads the clock of each datastore given, all at once: those that answered
/// their ping, so one that does not is never asked.
pub async fn read_clocks(
    postgres: Option<&PgPool>,
    clickhouse: Option<&ClickHouseClient>,
    cache: Option<&dyn CacheBackend>,
) -> Vec<ClockReading> {
    let valkey = cache.and_then(CacheBackend::as_valkey);
    let readings = tokio::join!(
        async {
            let pool = postgres?;
            // clock_timestamp(), not now(): now() is when the transaction began.
            let read = sqlx::query_scalar::<_, f64>(
                "SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::float8",
            )
            .fetch_one(pool);
            read_clock(ClockSource::Postgres, read).await
        },
        async {
            let client = clickhouse?;
            let read = async {
                let rows = client
                    .query_json_rows::<ClickHouseClock>(
                        "SELECT toUnixTimestamp64Milli(now64(3)) AS ms",
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                rows.first()
                    .and_then(|row| match &row.ms {
                        Value::String(text) => text.parse::<f64>().ok(),
                        other => other.as_f64(),
                    })
                    .ok_or_else(|| "it answered no time".to_string())
            };
            read_clock(ClockSource::Clickhouse, read).await
        },
        async {
            let valkey = valkey?;
            let read = async { valkey.server_time_ms().await.map(|ms| ms as f64) };
            read_clock(ClockSource::Valkey, read).await
        },
    );
    [readings.0, readings.1, readings.2]
        .into_iter()
        .flatten()
        .collect()
}

/// What the clocks say (`clockFindings`): the pair furthest apart, or that
/// none could be compared while a datastore answers.
pub fn clock_findings(readings: &[ClockReading], install_kind: InstallKind) -> Vec<HealthFinding> {
    if readings.is_empty() {
        return vec![finding(
            "clock-skew-unchecked",
            InstallationHealthLevel::Warn,
            install_kind,
        )
        .build()];
    }
    let Some(furthest) = readings
        .iter()
        .filter(|reading| reading.proven_ms() > WARN_MS)
        .max_by(|left, right| left.proven_ms().total_cmp(&right.proven_ms()))
    else {
        return Vec::new();
    };
    let apart_ms = furthest.proven_ms();
    let mut built = finding(
        "clock-skew",
        if apart_ms > FIX_MS {
            InstallationHealthLevel::Fix
        } else {
            InstallationHealthLevel::Warn
        },
        install_kind,
    )
    .value("datastore", furthest.source.name())
    .plural("amount", length_of_time(apart_ms / 1000.0));
    // The catalogue's words say this app's clock is ahead.
    if furthest.offset_ms > 0.0 {
        built = built.words(catalogue().sentence("clockSkewBehind"));
    }
    vec![built.build()]
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIND: InstallKind = InstallKind::Kubernetes;

    fn reading(source: ClockSource, offset_ms: f64, round_trip_ms: f64) -> ClockReading {
        ClockReading {
            source,
            offset_ms,
            round_trip_ms,
        }
    }

    #[tokio::test]
    async fn a_clock_that_was_not_read_is_in_the_log_with_why() {
        let log = ou_testkit::CapturedLog::default();
        let listening = log.listen();
        let refused = async { Err::<f64, _>("permission denied") };
        assert!(read_clock(ClockSource::Postgres, refused).await.is_none());
        drop(listening);
        assert_eq!(
            log.lines(),
            ["WARN AdminHealth: could not read PostgreSQL's clock, so it is not compared: permission denied"]
        );
    }

    #[test]
    fn only_what_a_reading_proves_counts() {
        use ClockSource::{Clickhouse, Postgres, Valkey};
        assert!(clock_findings(&[reading(Postgres, 1_999.0, 0.0)], KIND).is_empty());
        // Three seconds apart by a read that took two: one second is proven.
        assert!(clock_findings(&[reading(Postgres, -3_000.0, 2_000.0)], KIND).is_empty());

        let warn = clock_findings(
            &[
                reading(Postgres, 2_500.0, 10.0),
                reading(Clickhouse, -12_010.0, 20.0),
                reading(Valkey, 0.0, 1.0),
            ],
            KIND,
        );
        assert_eq!(warn.len(), 1);
        assert_eq!(warn[0].id, "clock-skew");
        assert_eq!(warn[0].level, InstallationHealthLevel::Warn);
        assert!(
            warn[0]
                .sentence
                .contains("is 12 seconds ahead of ClickHouse's"),
            "{}",
            warn[0].sentence
        );

        let fix = clock_findings(&[reading(Valkey, 3_700_000.0, 2.0)], KIND);
        assert_eq!(fix[0].level, InstallationHealthLevel::Fix);
        assert!(
            fix[0].sentence.contains("is 1 hour behind Valkey's"),
            "{}",
            fix[0].sentence
        );
    }

    #[test]
    fn clocks_that_could_not_be_read_are_said_so() {
        let unread = clock_findings(&[], KIND);
        assert_eq!(unread[0].id, "clock-skew-unchecked");
        assert_eq!(unread[0].level, InstallationHealthLevel::Warn);
        assert!(!unread[0].sentence.is_empty());
    }

    #[tokio::test]
    async fn a_clock_that_fails_or_is_slow_is_not_compared() {
        let failed = read_clock(ClockSource::Valkey, async { Err::<f64, _>("no") }).await;
        assert_eq!(failed, None);
        let slow = read_clock(ClockSource::Valkey, async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            Ok::<f64, String>(0.0)
        })
        .await;
        assert_eq!(slow, None);
        assert!(read_clocks(None, None, None).await.is_empty());
        let ours = Utc::now().timestamp_millis() as f64;
        let read = read_clock(ClockSource::Postgres, async move { Ok::<_, String>(ours) }).await;
        assert!(read.is_some_and(|reading| reading.proven_ms() < WARN_MS));
    }
}
