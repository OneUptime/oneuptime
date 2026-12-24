//! What is normal for how many logs, spans or exceptions a check counted, as far as the anomaly
//! conditions of its step ask.

use super::TelemetryMonitorEvaluator;
use crate::anomaly::count_history::{CountHistory, CountedTelemetry};
use crate::anomaly::exception_history::days_of_exceptions;
use crate::anomaly::exception_reads::{CountedExceptions, ExceptionHistory};
use crate::anomaly::payload::{Normal, NormalCount, NormalExceptions};
use crate::anomaly::settings::{anomaly_conditions, AnomalySettings};
use crate::criteria_types::extra_check_on;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

/// The window a check counted in.
#[derive(Debug, Clone, Copy)]
pub(super) struct CountedWindow {
    pub(super) end: DateTime<Utc>,
    pub(super) seconds: i64,
}

impl TelemetryMonitorEvaluator {
    /// What is normal for a count of logs or spans, once for each way the conditions of a step
    /// on `check_on` look back.
    pub(super) async fn read_count_baselines(
        &self,
        step: &Map<String, Value>,
        check_on: &str,
        counted: &CountedTelemetry,
        window: CountedWindow,
    ) -> Vec<NormalCount> {
        let history = CountHistory {
            clickhouse: &self.clickhouse,
            kept: &self.kept_counts,
        };
        let mut asked: Vec<AnomalySettings> = Vec::new();
        let mut baselines = Vec::new();
        for condition in anomaly_conditions(step, check_on) {
            let settings = AnomalySettings::of(condition);
            let is_same = |other: &AnomalySettings| {
                other.window_days == settings.window_days
                    && other.min_samples == settings.min_samples
            };
            if asked.iter().any(is_same) {
                continue;
            }
            asked.push(settings);
            let read = history.read(counted, window.end, window.seconds, &settings);
            let normal = read.await.unwrap_or_else(|error| {
                tracing::warn!(check_on, %error, "what is normal for a count could not be read");
                Some(Normal::Unread)
            });
            baselines.extend(normal.map(|normal| NormalCount {
                window_days: settings.window_days,
                min_samples: settings.min_samples,
                normal,
            }));
        }
        baselines
    }

    /// The same for a count of exceptions.
    pub(super) async fn read_exception_baselines(
        &self,
        step: &Map<String, Value>,
        counted: &CountedExceptions<'_>,
        window: CountedWindow,
    ) -> Vec<NormalExceptions> {
        let history = ExceptionHistory {
            pool: &self.pool,
            clickhouse: &self.clickhouse,
            kept: &self.kept_exceptions,
        };
        let mut asked: Vec<u32> = Vec::new();
        let mut baselines = Vec::new();
        for condition in anomaly_conditions(step, extra_check_on::EXCEPTION_COUNT) {
            let days = days_of_exceptions(&AnomalySettings::of(condition));
            if asked.contains(&days) {
                continue;
            }
            asked.push(days);
            let read = history.read(counted, window.end, window.seconds, days);
            let normal = match read.await {
                Ok(baseline) => baseline.map(Normal::Known),
                Err(error) => {
                    tracing::warn!(
                        project_id = %counted.project_id,
                        %error,
                        "what is normal for a count of exceptions could not be read"
                    );
                    Some(Normal::Unread)
                }
            };
            baselines.extend(normal.map(|normal| NormalExceptions {
                window_days: days,
                normal,
            }));
        }
        baselines
    }
}
