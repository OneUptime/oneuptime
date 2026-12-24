//! Lengths of time as the evaluation log says them (`MetricWindowCoverage.describeDuration`).

const MINUTE_MS: f64 = 60_000.0;

/// What a length is counted in: the largest unit that it fills at least twice, so 90 minutes stay
/// "90 minutes" and two hours are "2 hours".
#[derive(Debug, Clone, Copy)]
enum LengthUnit {
    Minute,
    Hour,
    Day,
}

impl LengthUnit {
    fn of(milliseconds: f64) -> Self {
        [Self::Day, Self::Hour]
            .into_iter()
            .find(|unit| milliseconds >= 2.0 * unit.milliseconds())
            .unwrap_or(Self::Minute)
    }

    const fn milliseconds(self) -> f64 {
        match self {
            Self::Minute => MINUTE_MS,
            Self::Hour => 60.0 * MINUTE_MS,
            Self::Day => 24.0 * 60.0 * MINUTE_MS,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Minute => "minute",
            Self::Hour => "hour",
            Self::Day => "day",
        }
    }

    /// How many whole ones are in a length.
    fn count_in(self, milliseconds: f64) -> f64 {
        (milliseconds / self.milliseconds()).floor()
    }
}

/// "15 minutes", "1 minute", "2 hours", "7 days".
pub(crate) fn length_of(milliseconds: f64) -> String {
    if milliseconds < MINUTE_MS {
        return "less than a minute".to_string();
    }
    let unit = LengthUnit::of(milliseconds);
    counted(unit.count_in(milliseconds), unit.name())
}

/// "4-minute", as in "a 4-minute gap".
pub(super) fn length_before_a_noun(milliseconds: f64) -> String {
    let unit = LengthUnit::of(milliseconds);
    let count = unit.count_in(milliseconds).max(1.0);
    format!("{count}-{}", unit.name())
}

/// "2 of 15 minutes", and "45 minutes of 2 hours" where the part does not fill the unit of the
/// whole.
pub(super) fn part_of(part_ms: f64, whole_ms: f64) -> String {
    let whole = length_of(whole_ms);
    match LengthUnit::of(whole_ms).count_in(part_ms) {
        count if count >= 1.0 => format!("{count} of {whole}"),
        _ => format!("{} of {whole}", length_of(part_ms)),
    }
}

/// "1 day", "7 days".
pub(crate) fn counted(count: f64, unit: &str) -> String {
    let plural = if count == 1.0 { "" } else { "s" };
    format!("{} {unit}{plural}", crate::criteria::js_number(count))
}
