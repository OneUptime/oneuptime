//! Whether two copies of the same data still agree (Node's
//! `Types/DataObservability/DataReconciliation`), as the comparison reads
//! them.
//!
//! Each side is read by a data check of its own, so the two are read at
//! different moments. Two values are compared only when they were read close
//! enough together to be about the same data; until then, the reconciliation
//! waits. A side whose check failed fails it.

use chrono::{DateTime, Utc};

/// How close together two values must be read to be compared
/// (`PAIRING_WINDOW_IN_MINUTES`).
pub const PAIRING_WINDOW_IN_MINUTES: i64 = 15;

/// How a difference is held to the tolerance (`DataReconciliationToleranceType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToleranceType {
    /// The difference may be at most this many.
    Absolute,
    /// The difference may be at most this percentage of the source's value.
    Percent,
}

impl ToleranceType {
    /// A reconciliation's tolerance type as its row keeps it: `Percent`, or
    /// `Absolute` for anything else, as Node compares it.
    pub fn read(value: &str) -> Self {
        if value == "Percent" {
            Self::Percent
        } else {
            Self::Absolute
        }
    }
}

/// A reconciliation's status (`DataReconciliationStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconciliationStatus {
    /// The two agree.
    InStep,
    /// The two have drifted beyond the tolerance.
    Drifted,
    /// A side has not been read yet, or the two were read too far apart.
    Waiting,
    /// A side's check could not run.
    Failed,
}

impl ReconciliationStatus {
    /// Node's word for it, as the reconciliation's row keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InStep => "In Step",
            Self::Drifted => "Drifted",
            Self::Waiting => "Waiting",
            Self::Failed => "Failed",
        }
    }
}

/// One side, as its check last read it (`DataReconciliationSide`).
#[derive(Debug, Clone, PartialEq)]
pub struct ReconciliationSide {
    /// Its value.
    pub value: Option<f64>,
    /// When it was read.
    pub read_at: Option<DateTime<Utc>>,
    /// Whether its check's last run failed.
    pub failed: bool,
    /// Why, when it says.
    pub message: Option<String>,
}

/// Two values compared (`DataReconciliationComparison`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReconciliationComparison {
    /// The target's value less the source's.
    pub difference: f64,
    /// The difference as a percentage of the source's value: 0 when both are 0.
    pub difference_percent: f64,
    /// Whether the difference is beyond the tolerance.
    pub is_drifted: bool,
}

/// What two values say, held to the tolerance (`compareReconciliationValues`).
pub fn compare_reconciliation_values(
    source_value: f64,
    target_value: f64,
    tolerance_type: ToleranceType,
    tolerance: f64,
) -> ReconciliationComparison {
    let difference = target_value - source_value;
    let distance = difference.abs();
    let difference_percent = if source_value == 0.0 {
        if distance == 0.0 {
            0.0
        } else {
            100.0
        }
    } else {
        distance / source_value.abs() * 100.0
    };
    let tolerance = js_max(0.0, tolerance);
    ReconciliationComparison {
        difference,
        difference_percent,
        is_drifted: match tolerance_type {
            ToleranceType::Percent => difference_percent > tolerance,
            ToleranceType::Absolute => distance > tolerance,
        },
    }
}

/// `Math.max(a, b)`: NaN when either is.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// What two sides say (`DataReconciliationOutcome`).
#[derive(Debug, Clone, PartialEq)]
pub enum ReconciliationOutcome {
    /// A side failed, or the reconciliation waits: why.
    NotCompared {
        /// Failed or Waiting.
        status: ReconciliationStatus,
        /// Why.
        message: String,
    },
    /// The two values were compared.
    Compared {
        /// In Step or Drifted.
        status: ReconciliationStatus,
        /// What they say.
        comparison: ReconciliationComparison,
        /// When the later of the two was read: what the comparison is as of.
        compared_at: DateTime<Utc>,
    },
}

impl ReconciliationOutcome {
    /// The status it gives the reconciliation.
    pub fn status(&self) -> ReconciliationStatus {
        match self {
            Self::NotCompared { status, .. } | Self::Compared { status, .. } => *status,
        }
    }
}

/// `Math.round(value)`: the nearest integer, halves up.
fn js_round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// What two sides say: a failed side fails the reconciliation, a side not
/// read yet or read too far from the other makes it wait, and two values read
/// together are compared (`reconcileSides`).
pub fn reconcile_sides(
    source: &ReconciliationSide,
    target: &ReconciliationSide,
    tolerance_type: ToleranceType,
    tolerance: f64,
) -> ReconciliationOutcome {
    for (name, side) in [("source", source), ("target", target)] {
        if side.failed {
            let reason = side
                .message
                .as_deref()
                .filter(|message| !message.is_empty())
                .unwrap_or("no reason given");
            return ReconciliationOutcome::NotCompared {
                status: ReconciliationStatus::Failed,
                message: format!("The {name}'s check could not run: {reason}"),
            };
        }
    }
    let (Some(source_value), Some(target_value), Some(source_read_at), Some(target_read_at)) =
        (source.value, target.value, source.read_at, target.read_at)
    else {
        return ReconciliationOutcome::NotCompared {
            status: ReconciliationStatus::Waiting,
            message: "Waiting for both sides to be read.".to_string(),
        };
    };
    let apart_in_ms = (source_read_at.timestamp_millis() - target_read_at.timestamp_millis()).abs();
    if apart_in_ms > PAIRING_WINDOW_IN_MINUTES * 60 * 1000 {
        let minutes = js_round(apart_in_ms as f64 / 60_000.0);
        return ReconciliationOutcome::NotCompared {
            status: ReconciliationStatus::Waiting,
            message: format!(
                "The sides were last read {minutes} minutes apart: waiting for both to be read together."
            ),
        };
    }
    let comparison =
        compare_reconciliation_values(source_value, target_value, tolerance_type, tolerance);
    ReconciliationOutcome::Compared {
        status: if comparison.is_drifted {
            ReconciliationStatus::Drifted
        } else {
            ReconciliationStatus::InStep
        },
        comparison,
        compared_at: if source_read_at > target_read_at {
            source_read_at
        } else {
            target_read_at
        },
    }
}
