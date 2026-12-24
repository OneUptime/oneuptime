//! How near the series of a check are to meeting a condition on a metric that none of them meets:
//! all values of one may meet it and not cover its window yet, or its trend may head for the
//! threshold of a forecast.
//!
//! The evaluation log tells of the nearest one, which answers why nothing opened
//! (`MetricMonitorCriteria.getClosestWaitingEvaluation`, `getClosestForecastEvaluation`).

/// How near a series is to meeting a condition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Nearness {
    /// It waits for a full window of data, and has so many milliseconds of it.
    Waits { covered_ms: i64 },
    /// Where it is forecast to be, and whether that has to be above the threshold.
    Forecast { projected: f64, is_above: bool },
    /// It cannot be forecast.
    Unknown,
}

impl Nearness {
    fn is_nearer_than(self, other: Self) -> bool {
        match (self, other) {
            (Self::Waits { covered_ms: own }, Self::Waits { covered_ms }) => own > covered_ms,
            (
                Self::Forecast {
                    projected: own,
                    is_above,
                },
                Self::Forecast { projected, .. },
            ) => {
                if is_above {
                    own > projected
                } else {
                    own < projected
                }
            }
            (Self::Forecast { .. }, Self::Unknown) => true,
            _ => false,
        }
    }
}

/// The series that is nearest to meeting a condition, of those that were added.
#[derive(Debug, Default)]
pub(super) struct NearestSeries {
    nearest: Option<(Nearness, String)>,
    /// How many of them wait for a full window of data.
    waiting: usize,
}

impl NearestSeries {
    /// Adds a series, and why it does not meet the condition yet.
    pub(super) fn add(&mut self, nearness: Nearness, why: impl FnOnce() -> String) {
        self.waiting += usize::from(matches!(nearness, Nearness::Waits { .. }));
        let nearest = self.nearest.as_ref().map(|(nearest, _)| *nearest);
        if nearest.is_none_or(|nearest| nearness.is_nearer_than(nearest)) {
            self.nearest = Some((nearness, why()));
        }
    }

    /// What the log says of the condition. `None` when no series was added.
    pub(super) fn told(self) -> Option<String> {
        let (_, nearest) = self.nearest?;
        let waiting = self.waiting;
        Some(if waiting > 1 {
            format!("{waiting} series are waiting for a full window of data. Closest: {nearest}")
        } else {
            nearest
        })
    }
}
