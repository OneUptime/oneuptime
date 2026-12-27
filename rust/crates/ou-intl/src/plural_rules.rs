//! `Intl.PluralRules`

use crate::decimal::Decimal;
use crate::locale::{requested, resolve, Locale};
use crate::options::Options;
use crate::plural::Rules;
use crate::rounding::Rounding;
use crate::value::{Error, Value};

const SERVICE: &str = "Intl.PluralRules";

#[derive(Debug)]
pub(crate) struct PluralRules {
    locale: Locale,
    is_ordinal: bool,
    notation: &'static str,
    compact_display: &'static str,
    rounding: Rounding,
    rules: Rules,
}

impl PluralRules {
    pub(crate) fn new(locales: &Value, options: &Value) -> Result<PluralRules, Error> {
        let requested = requested(locales)?;
        let options = Options::required(SERVICE, options)?;
        options.check_matcher()?;
        let is_ordinal = options.one_of("type", &["cardinal", "ordinal"])? == Some("ordinal");
        let notation = options
            .one_of(
                "notation",
                &["standard", "scientific", "engineering", "compact"],
            )?
            .unwrap_or("standard");
        let compact_display = options
            .one_of("compactDisplay", &["short", "long"])?
            .unwrap_or("short");
        let rounding = Rounding::read(&options, (0, 3), notation == "compact")?;
        let locale = resolve("PluralRules", &requested).without_settings();
        Ok(PluralRules {
            rules: Rules::new(&locale.data_name(), is_ordinal),
            locale,
            is_ordinal,
            notation,
            compact_display,
            rounding,
        })
    }

    pub(crate) fn resolved(&self) -> Value {
        let kind = if self.is_ordinal {
            "ordinal"
        } else {
            "cardinal"
        };
        let mut entries = vec![
            ("locale", Value::text(self.locale.tag())),
            ("type", Value::text(kind)),
            ("notation", Value::text(self.notation)),
        ];
        if self.notation == "compact" {
            entries.push(("compactDisplay", Value::text(self.compact_display)));
        }
        entries.extend(self.rounding.resolved_digits());
        let forms = self.rules.forms().into_iter().map(Value::text).collect();
        entries.push(("pluralCategories", Value::List(forms)));
        entries.extend(self.rounding.resolved_mode());
        Value::object(entries)
    }

    pub(crate) fn select(&self, number: &Value) -> Result<&'static str, Error> {
        if matches!(number, Value::BigInt(_)) {
            return Err(Error::type_error(
                "Cannot convert a BigInt value to a number",
            ));
        }
        Ok(self.form(number.to_number()))
    }

    fn form(&self, number: f64) -> &'static str {
        let mut number = Decimal::of_number(number);
        // How far the point moves for a number of this size: "1.2 million", "1.2E6".
        let shift: Option<fn(i32) -> i32> = match self.notation {
            "compact" => Some(|magnitude| -(magnitude.clamp(0, 14) / 3 * 3)),
            "scientific" => Some(|magnitude| -magnitude),
            "engineering" => Some(|magnitude| magnitude.rem_euclid(3) - magnitude),
            _ => None,
        };
        match shift.filter(|_| !number.has_no_digits()) {
            Some(shift) => {
                // They have the form of a million.
                number.exponent = -self.rounding.apply_shifted(&mut number, shift);
            }
            None => self.rounding.apply(&mut number),
        }
        self.rules.form(&number)
    }

    pub(crate) fn select_range(&self, start: &Value, end: &Value) -> Result<&'static str, Error> {
        let ends = [("startRange", start), ("endRange", end)];
        for (name, value) in ends {
            if *value == Value::Undefined {
                return Err(Error::type_error(format!("Invalid {name} : undefined")));
            }
        }
        for (_, value) in ends {
            if matches!(value, Value::BigInt(_)) {
                return Err(Error::type_error(
                    "Cannot convert a BigInt value to a number",
                ));
            }
        }
        for (name, value) in ends {
            if value.to_number().is_nan() {
                return Err(Error::range(format!("Invalid {name} : NaN")));
            }
        }
        let (first, second) = (self.form(start.to_number()), self.form(end.to_number()));
        Ok(self.rules.form_of_range(first, second))
    }
}
