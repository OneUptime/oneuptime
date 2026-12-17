//! How sure Data Security is that a finding is real (Node's `DataConfidence.ts`).

use serde::{Deserialize, Serialize};
use std::fmt;

/// How sure a finding is.
///
/// Only High and Medium findings make a store sensitive and can open an issue; Low findings are
/// shown on the store, folded away, for a person to judge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DataConfidence {
    /// The shape matches but nothing confirms it.
    Low,
    /// The value passed its validator with nothing around it to confirm it, or the column's
    /// name says what it holds and some values agree.
    Medium,
    /// The value passed its validator - a checksum, the format's own rules - and either words
    /// around it or the column it sits in say what it is, or, for a column, most of its sampled
    /// values are that type.
    High,
}

impl DataConfidence {
    /// As a finding stores it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
        }
    }

    /// Its rank (`DATA_CONFIDENCE_RANK`): 0 for Low to 2 for High.
    pub fn rank(self) -> i64 {
        match self {
            Self::Low => 0,
            Self::Medium => 1,
            Self::High => 2,
        }
    }

    /// The level above, High at most.
    pub(crate) fn raised(self) -> Self {
        match self {
            Self::Low => Self::Medium,
            Self::Medium | Self::High => Self::High,
        }
    }

    /// The level below, Low at least.
    pub(crate) fn lowered(self) -> Self {
        match self {
            Self::High => Self::Medium,
            Self::Medium | Self::Low => Self::Low,
        }
    }

    /// The surer of two (`higherConfidence`).
    pub fn higher(self, other: Self) -> Self {
        self.max(other)
    }

    /// Whether a finding at this confidence counts toward a store's sensitivity
    /// (`isConfidentEnough`).
    pub fn is_confident_enough(self) -> bool {
        self >= Self::Medium
    }
}

impl fmt::Display for DataConfidence {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_is_raised_to_high_at_most_and_lowered_to_low_at_least() {
        use DataConfidence::{High, Low, Medium};
        assert_eq!(
            [Low, Medium, High].map(DataConfidence::raised),
            [Medium, High, High]
        );
        assert_eq!(
            [Low, Medium, High].map(DataConfidence::lowered),
            [Low, Low, Medium]
        );
        assert_eq!([Low, Medium, High].map(DataConfidence::rank), [0, 1, 2]);
        assert_eq!(Medium.higher(Low), Medium);
        assert!(Medium.is_confident_enough() && !Low.is_confident_enough());
        assert_eq!(High.to_string(), "High");
        assert_eq!(
            serde_json::to_string(&Medium).ok().as_deref(),
            Some("\"Medium\"")
        );
    }
}
