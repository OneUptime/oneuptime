//! How many digits a number is written with: the options that `NumberFormat`, `PluralRules` and
//! `DurationFormat` share.

use crate::decimal::{Decimal, RoundingMode};
use crate::options::Options;
use crate::value::{Error, Value};

const INCREMENTS: [usize; 15] = [
    1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000,
];

/// Whether the digits after the point or all of them count, where the options name both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Priority {
    Auto,
    MorePrecision,
    LessPrecision,
}

/// `SetNumberFormatDigitOptions` of ECMA-402.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rounding {
    least_integer: usize,
    /// The least and the most digits after the point.
    fraction: Option<(usize, usize)>,
    /// The least and the most digits from the first that is not zero.
    significant: Option<(usize, usize)>,
    increment: u32,
    mode: RoundingMode,
    priority: Priority,
    /// Whether "1.00" is written "1".
    strips_zeros: bool,
}

impl Rounding {
    /// Reads the options; `usual` is how many digits after the point there are without them.
    pub(crate) fn read(
        options: &Options<'_>,
        usual: (usize, usize),
        is_compact: bool,
    ) -> Result<Rounding, Error> {
        let least_integer = options.number("minimumIntegerDigits", 1, 21)?.unwrap_or(1);
        let has = |name: &str| options.has(name);
        let has_fraction = has("minimumFractionDigits") || has("maximumFractionDigits");
        let has_significant = has("minimumSignificantDigits") || has("maximumSignificantDigits");
        let increment = options.number("roundingIncrement", 1, 5000)?.unwrap_or(1);
        if !INCREMENTS.contains(&increment) {
            return Err(out_of_range("roundingIncrement"));
        }
        let mode = options.one_of("roundingMode", &RoundingMode::NAMES)?;
        let priority = options.one_of(
            "roundingPriority",
            &["auto", "morePrecision", "lessPrecision"],
        )?;
        let priority = match priority {
            Some("morePrecision") => Priority::MorePrecision,
            Some("lessPrecision") => Priority::LessPrecision,
            _ => Priority::Auto,
        };
        let zeros = options.one_of("trailingZeroDisplay", &["auto", "stripIfInteger"])?;

        let is_auto = priority == Priority::Auto;
        let needs_significant = !is_auto || has_significant;
        let needs_fraction = !is_auto || !(has_significant || (!has_fraction && is_compact));
        let significant = if needs_significant {
            let least = options
                .number("minimumSignificantDigits", 1, 21)?
                .unwrap_or(1);
            let most = options
                .number("maximumSignificantDigits", least, 21)?
                .unwrap_or(21);
            Some((least, most))
        } else {
            None
        };
        let fraction = if needs_fraction {
            Some(fraction_digits(options, usual)?)
        } else {
            None
        };
        let mut rounding = Rounding {
            least_integer,
            fraction,
            significant,
            increment: increment as u32,
            mode: RoundingMode::named(mode.unwrap_or_default()),
            priority,
            strips_zeros: zeros == Some("stripIfInteger"),
        };
        if !needs_significant && !needs_fraction {
            rounding.fraction = Some((0, 0));
            rounding.significant = Some((1, 2));
            rounding.priority = Priority::MorePrecision;
        }
        if increment != 1 {
            match rounding.fraction {
                Some((least, most)) if rounding.significant.is_none() => {
                    if least != most {
                        return Err(out_of_range("maximumFractionDigits"));
                    }
                }
                _ => return Err(Error::type_error("RoundingType is not fractionDigits")),
            }
        }
        Ok(rounding)
    }

    /// The options of the digits, as `resolvedOptions` lists them.
    pub(crate) fn resolved_digits(&self) -> Vec<(&'static str, Value)> {
        let number = |number: usize| Value::Number(number as f64);
        let mut entries = vec![("minimumIntegerDigits", number(self.least_integer))];
        if let Some((least, most)) = self.fraction {
            entries.push(("minimumFractionDigits", number(least)));
            entries.push(("maximumFractionDigits", number(most)));
        }
        if let Some((least, most)) = self.significant {
            entries.push(("minimumSignificantDigits", number(least)));
            entries.push(("maximumSignificantDigits", number(most)));
        }
        entries
    }

    /// The options of the way to round, as `resolvedOptions` lists them.
    pub(crate) fn resolved_mode(&self) -> Vec<(&'static str, Value)> {
        let priority = match self.priority {
            Priority::Auto => "auto",
            Priority::MorePrecision => "morePrecision",
            Priority::LessPrecision => "lessPrecision",
        };
        let zeros = if self.strips_zeros {
            "stripIfInteger"
        } else {
            "auto"
        };
        vec![
            ("roundingIncrement", Value::Number(self.increment.into())),
            ("roundingMode", Value::text(self.mode.name())),
            ("roundingPriority", Value::text(priority)),
            ("trailingZeroDisplay", Value::text(zeros)),
        ]
    }

    /// Rounds a number and says which digits of it are shown.
    pub(crate) fn apply(&self, number: &mut Decimal) {
        let digits = |count: usize| i32::try_from(count).unwrap_or(i32::MAX);
        number.show_integer_digits(self.least_integer);
        let least_fraction = match (self.fraction, self.significant) {
            (Some((least, most)), None) => {
                number.round(-digits(most), self.increment, self.mode);
                digits(least)
            }
            (None, Some((least, most))) => {
                number.round(number.magnitude() - digits(most) + 1, 1, self.mode);
                digits(least) - 1 - number.magnitude()
            }
            (Some(fraction), Some(significant)) => {
                let by_fraction = -digits(fraction.1);
                let mut by_significant = number.magnitude() - digits(significant.1) + 1;
                let wants_more = self.priority != Priority::LessPrecision;
                if !number.has_no_digits() {
                    let before = number.magnitude();
                    let magnitude = if wants_more {
                        by_fraction.min(by_significant)
                    } else {
                        by_fraction.max(by_significant)
                    };
                    number.round(magnitude, 1, self.mode);
                    let grew = !number.has_no_digits() && number.magnitude() != before;
                    if grew && by_fraction == by_significant {
                        by_significant += 1;
                    }
                }
                if (by_significant <= by_fraction) == wants_more {
                    digits(significant.0) - 1 - number.magnitude()
                } else {
                    digits(fraction.0)
                }
            }
            (None, None) => 0,
        };
        if self.strips_zeros && number.operands().t == 0 {
            number.show_fraction_digits(0);
        } else {
            number.show_fraction_digits(least_fraction.max(0));
        }
    }

    /// `chooseMultiplierAndApply`: moves the point by what `shift_of` says of the number's size,
    /// and rounds; 999.9 thousand becomes 1 million. Returns how far the point moved.
    pub(crate) fn apply_shifted(&self, number: &mut Decimal, shift_of: impl Fn(i32) -> i32) -> i32 {
        let magnitude = number.magnitude();
        let shift = shift_of(magnitude);
        number.shift(shift);
        self.apply(number);
        if number.has_no_digits() || number.magnitude() == magnitude + shift {
            return shift;
        }
        let next = shift_of(magnitude + 1);
        if next != shift {
            number.shift(next - shift);
            self.apply(number);
        }
        next
    }
}

/// The least and the most digits after the point.
fn fraction_digits(options: &Options<'_>, usual: (usize, usize)) -> Result<(usize, usize), Error> {
    let least = options.number("minimumFractionDigits", 0, 100)?;
    let most = options.number("maximumFractionDigits", 0, 100)?;
    Ok(match (least, most) {
        (None, None) => usual,
        (Some(least), None) => (least, usual.1.max(least)),
        (None, Some(most)) => (usual.0.min(most), most),
        (Some(least), Some(most)) if least > most => {
            return Err(out_of_range("maximumFractionDigits"))
        }
        (Some(least), Some(most)) => (least, most),
    })
}

fn out_of_range(name: &str) -> Error {
    Error::range(format!("{name} value is out of range."))
}
