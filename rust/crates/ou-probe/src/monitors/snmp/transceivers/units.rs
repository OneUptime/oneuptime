//! What the numbers of an optic mean: degrees C, volts, milliamperes and dBm.

use super::*;

pub(super) const TEMPERATURE: &str = "temperature";
pub(super) const VOLTAGE: &str = "voltage";
pub(super) const BIAS_CURRENT: &str = "biasCurrent";
pub(super) const TX_POWER: &str = "txPower";
pub(super) const RX_POWER: &str = "rxPower";

/// No light at all has no number of dBm. This is what switches print for it, below what any
/// receiver in use notices.
const NO_LIGHT_DBM: f64 = -40.0;

/// What agents answer for a value they cannot read: the ends of the range (HPE Comware), the two
/// marks of RFC 3433, and that of Cambium.
const NO_VALUES: [i64; 5] = [
    2_147_483_647,
    -2_147_483_648,
    1_000_000_000,
    -1_000_000_000,
    -32_768,
];

/// How a maker counts in a column.
#[derive(Debug, Clone, Copy)]
pub(super) enum Unit {
    /// In steps of this decimal place.
    Steps(i32),
    /// The same of a power in dBm.
    DbmSteps(i32),
    Microwatts,
    TenthsOfMicrowatts,
}

impl Unit {
    /// The value of a column as it is shown, unless the agent could not read it.
    pub(super) fn read(self, row: &Row, column: u32) -> Option<f64> {
        let raw = known(row.number(column)?)?;
        let steps = |places| round_to(raw / 10_f64.powi(places), places);
        Some(match self {
            Self::Steps(places) => steps(places),
            Self::DbmSteps(places) => dbm(steps(places)),
            Self::Microwatts => dbm_of_milliwatts(raw / 1000.0),
            Self::TenthsOfMicrowatts => dbm_of_milliwatts(raw / 10.0 / 1000.0),
        })
    }
}

/// A number that an agent did not answer in place of one.
pub(super) fn known(raw: i64) -> Option<f64> {
    (!NO_VALUES.contains(&raw)).then_some(raw as f64)
}

/// Rounds a half up, as the Node probe did.
pub(super) fn round_to(value: f64, places: i32) -> f64 {
    let factor = 10_f64.powi(places);
    (value * factor + 0.5).floor() / factor
}

pub(super) fn dbm(dbm: f64) -> f64 {
    round_to(dbm.max(NO_LIGHT_DBM), 2)
}

pub(super) fn dbm_of_milliwatts(milliwatts: f64) -> f64 {
    dbm(10.0 * milliwatts.max(0.0).log10())
}

/// Adds a reading of a whole optic.
pub(super) fn add_reading(
    optic: &mut SnmpTransceiverResult,
    kind: &str,
    value: f64,
    thresholds: Option<SnmpTransceiverThresholds>,
) {
    let readings = vec![SnmpTransceiverReading { value, lane: None }];
    let measurement = SnmpTransceiverMeasurement {
        readings,
        thresholds,
    };
    optic.measurements.insert(kind.to_string(), measurement);
}

/// The limits that say something. An agent that fills in the same number for all of them has
/// none, and a low one that is not below the high one is wrong, as is the high one.
pub(super) fn meaningful(limits: SnmpTransceiverThresholds) -> Option<SnmpTransceiverThresholds> {
    let known: Vec<f64> = [
        limits.low_alarm,
        limits.low_warning,
        limits.high_warning,
        limits.high_alarm,
    ]
    .into_iter()
    .flatten()
    .collect();
    if known.len() > 1 && known.iter().all(|limit| *limit == known[0]) {
        return None;
    }
    let in_order = |low: Option<f64>, high: Option<f64>| match (low, high) {
        (Some(low), Some(high)) if low >= high => (None, None),
        as_they_are => as_they_are,
    };
    let (low_alarm, high_alarm) = in_order(limits.low_alarm, limits.high_alarm);
    let (low_warning, high_warning) = in_order(limits.low_warning, limits.high_warning);
    let limits = SnmpTransceiverThresholds {
        low_alarm,
        low_warning,
        high_warning,
        high_alarm,
    };
    (limits != SnmpTransceiverThresholds::default()).then_some(limits)
}
