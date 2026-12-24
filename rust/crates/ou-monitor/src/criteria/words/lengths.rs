//! Lengths of time as a finding says them (`MetricWindowCoverage.describeDuration`).

use crate::criteria::js_number;

/// A length of time in the largest unit it fills at least twice: "90 minutes", "2 hours", "7
/// days".
pub(crate) fn length_of(milliseconds: f64) -> String {
    let minutes = (milliseconds / 60_000.0).floor();
    let (count, unit) = match minutes {
        2_880.0.. => ((minutes / 1_440.0).floor(), "day"),
        120.0.. => ((minutes / 60.0).floor(), "hour"),
        1.0.. => (minutes, "minute"),
        _ => return "less than a minute".to_string(),
    };
    counted(count, unit)
}

/// "1 day", "7 days".
pub(crate) fn counted(count: f64, unit: &str) -> String {
    let plural = if count == 1.0 { "" } else { "s" };
    format!("{} {unit}{plural}", js_number(count))
}

#[cfg(test)]
mod tests {
    use super::length_of;

    #[test]
    fn a_length_is_told_in_the_largest_unit_it_fills_twice() {
        for (minutes, text) in [
            (0.9, "less than a minute"),
            (1.0, "1 minute"),
            (7.0, "7 minutes"),
            (119.0, "119 minutes"),
            (120.0, "2 hours"),
            (2_879.0, "47 hours"),
            (2_880.0, "2 days"),
            (10_080.0, "7 days"),
        ] {
            assert_eq!(length_of(minutes * 60_000.0), text);
        }
    }
}
