//! How the uptime figures of a status page are rounded, in its report and for API clients (Node's
//! `UptimeUtil`): down, so that nothing that was down reads 100%.

/// The decimals of a resource's or a group's uptime (its Uptime Percent Precision).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UptimePrecision {
    /// "99%".
    NoDecimal,
    /// "99.9%".
    OneDecimal,
    /// "99.99%".
    TwoDecimal,
    /// "99.999%".
    ThreeDecimal,
}

impl UptimePrecision {
    /// The precision a page keeps as `text` (`UptimePrecision.ts`), or none where none is chosen.
    pub fn from_stored(text: Option<&str>) -> Option<Self> {
        match text? {
            "99% (No Decimal)" => Some(Self::NoDecimal),
            "99.9% (One Decimal)" => Some(Self::OneDecimal),
            "99.99% (Two Decimal)" => Some(Self::TwoDecimal),
            "99.999% (Three Decimal)" => Some(Self::ThreeDecimal),
            _ => None,
        }
    }

    /// `percent` rounded down to these decimals.
    pub fn round_down(self, percent: f64) -> f64 {
        let factor = match self {
            Self::NoDecimal => 1.0,
            Self::OneDecimal => 10.0,
            Self::TwoDecimal => 100.0,
            Self::ThreeDecimal => 1000.0,
        };
        (percent.clamp(0.0, 100.0) * factor).floor() / factor
    }

    /// A group's uptime: the average of the figures shown for what is in it, rounded down, or none
    /// where nothing was measured.
    pub fn average(self, percents: &[f64]) -> Option<f64> {
        average(percents).map(|percent| self.round_down(percent))
    }
}

/// The plain average, or none of nothing.
pub(crate) fn average(percents: &[f64]) -> Option<f64> {
    (!percents.is_empty()).then(|| percents.iter().sum::<f64>() / percents.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_precision_a_page_can_be_given_rounds_down() -> Result<(), std::io::Error> {
        let options = std::fs::read_to_string(format!(
            "{}/../../../packages/Common/Types/StatusPage/UptimePrecision.ts",
            env!("CARGO_MANIFEST_DIR")
        ))?;
        // Down for 100 seconds in 30 days.
        let percent = (2_592_000.0 - 100.0) / 2_592_000.0 * 100.0;
        let rounded: Vec<Option<f64>> = options
            .split('"')
            .skip(1)
            .step_by(2)
            .map(|stored| UptimePrecision::from_stored(Some(stored)))
            .map(|precision| precision.map(|precision| precision.round_down(percent)))
            .collect();
        assert_eq!(rounded, [Some(99.0), Some(99.9), Some(99.99), Some(99.996)]);
        assert_eq!(UptimePrecision::from_stored(None), None);
        Ok(())
    }

    #[test]
    fn a_group_s_average_is_rounded_down_to_its_own_precision() {
        let resources = [95.92, 89.0];
        for (precision, shown) in [
            (UptimePrecision::NoDecimal, 92.0),
            (UptimePrecision::OneDecimal, 92.4),
            (UptimePrecision::TwoDecimal, 92.46),
        ] {
            assert_eq!(precision.average(&resources), Some(shown));
        }
        assert_eq!(UptimePrecision::OneDecimal.average(&[]), None);
    }
}
