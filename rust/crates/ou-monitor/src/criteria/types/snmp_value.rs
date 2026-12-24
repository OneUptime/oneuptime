//! A value an SNMP device sent, the varbind of a trap or the cell of a walked table, against what
//! a criteria asks of it (`SnmpTableCriteria.isValueMatch`).

use super::extra_filter_type;
use crate::criteria::filter_type;
use ou_config::js;
use serde_json::Value;

/// The number a text begins with, and what follows it: `-95 dBm` is -95 and `80MHz` is 80. No
/// exponent is read: `4.2e1` is 4.2 (`SnmpTableListUtil.parseNumericValue`).
fn leading_number(text: &str) -> Option<(f64, &str)> {
    let text = js::trim_start(text);
    let digits_from = |start: usize| text[start..].bytes().take_while(u8::is_ascii_digit).count();
    let sign = usize::from(text.starts_with(['-', '+']));
    let whole = digits_from(sign);
    let mut end = sign + whole;
    let fraction = if text[end..].starts_with('.') {
        digits_from(end + 1)
    } else {
        0
    };
    if fraction > 0 {
        end += 1 + fraction;
    }
    if whole + fraction == 0 {
        return None;
    }
    let number = text[..end].parse::<f64>().ok().filter(|n| n.is_finite())?;
    Some((number, &text[end..]))
}

/// What a filter names, without the blanks around it; none when it names nothing.
pub(super) fn asked_text(threshold: Option<&Value>) -> Option<String> {
    let text = js::value_to_string(threshold.filter(|value| !value.is_null())?);
    Some(js::trim(&text).to_string()).filter(|text| !text.is_empty())
}

/// The number a filter names: the whole of its text, or a number and its unit, "40%" or "42 °C".
/// "1,000" is no number, as in Node: read as 1 it would be met by nearly every value.
fn asked_number(asked: &str) -> Option<f64> {
    let whole = js::number(asked);
    if whole.is_finite() {
        return Some(whole);
    }
    let (number, rest) = leading_number(asked)?;
    let is_unit = |first: char| first.is_alphabetic() || matches!(first, '%' | '°');
    js::trim_start(rest).starts_with(is_unit).then_some(number)
}

/// What a filter asks for, in words: "is above 40", "contains on battery".
pub(super) fn asked_in_words(ft: &str, threshold: Option<&Value>) -> String {
    let words = match ft {
        filter_type::EQUAL_TO => "is equal to",
        filter_type::NOT_EQUAL_TO => "is not equal to",
        filter_type::CONTAINS => "contains",
        filter_type::NOT_CONTAINS => "does not contain",
        filter_type::GREATER_THAN => "is above",
        filter_type::GREATER_THAN_OR_EQUAL_TO => "is at or above",
        filter_type::LESS_THAN => "is below",
        filter_type::LESS_THAN_OR_EQUAL_TO => "is at or below",
        extra_filter_type::STARTS_WITH => "starts with",
        extra_filter_type::ENDS_WITH => "ends with",
        extra_filter_type::IS_EMPTY => return "is empty".to_string(),
        extra_filter_type::IS_NOT_EMPTY => return "is not empty".to_string(),
        other => other,
    };
    format!("{words} {}", asked_text(threshold).unwrap_or_default())
}

/// A value in both forms a person may compare it with: as the device sent it, and as it is shown.
/// A tunnel's status that came as 0 and is shown as "inactive" is Equal To both.
#[derive(Debug, Clone, Copy)]
pub(super) struct SnmpValue<'a> {
    pub(super) raw: &'a str,
    pub(super) display: &'a str,
    pub(super) number: Option<f64>,
}

impl<'a> SnmpValue<'a> {
    /// A value that is shown as it came.
    pub(super) fn of_text(text: &'a str) -> Self {
        Self {
            raw: text,
            display: text,
            number: leading_number(text).map(|(number, _)| number),
        }
    }

    /// Whether the value is what a filter asks for. Text is compared as written. A filter that
    /// names nothing is met by nothing, except one that asks whether there is a value.
    pub(super) fn meets(&self, ft: &str, threshold: Option<&Value>) -> bool {
        let is_empty = js::trim(self.raw).is_empty() && js::trim(self.display).is_empty();
        match ft {
            extra_filter_type::IS_EMPTY => return is_empty,
            extra_filter_type::IS_NOT_EMPTY => return !is_empty,
            _ => {}
        }
        let Some(asked) = asked_text(threshold) else {
            return false;
        };
        let any = |is: fn(&str, &str) -> bool| is(self.raw, &asked) || is(self.display, &asked);
        match ft {
            filter_type::EQUAL_TO => self.equals(&asked),
            filter_type::NOT_EQUAL_TO => !self.equals(&asked),
            filter_type::CONTAINS => any(|value, text| value.contains(text)),
            filter_type::NOT_CONTAINS => !any(|value, text| value.contains(text)),
            extra_filter_type::STARTS_WITH => any(|value, text| value.starts_with(text)),
            extra_filter_type::ENDS_WITH => any(|value, text| value.ends_with(text)),
            _ => self.compares(ft, &asked),
        }
    }

    /// As a number when the value is one and nothing else, so that "80MHz" is not equal to 80;
    /// else as text.
    fn equals(&self, asked: &str) -> bool {
        let is_only_a_number =
            leading_number(self.raw).is_some_and(|(_, rest)| js::trim(rest).is_empty());
        let asked_number = Some(js::number(asked)).filter(|number| number.is_finite());
        match (self.number, asked_number) {
            (Some(number), Some(asked)) if is_only_a_number => number == asked,
            _ => self.raw == asked || self.display == asked,
        }
    }

    fn compares(&self, ft: &str, asked: &str) -> bool {
        let (Some(number), Some(threshold)) = (self.number, asked_number(asked)) else {
            return false;
        };
        match ft {
            filter_type::GREATER_THAN => number > threshold,
            filter_type::GREATER_THAN_OR_EQUAL_TO => number >= threshold,
            filter_type::LESS_THAN => number < threshold,
            filter_type::LESS_THAN_OR_EQUAL_TO => number <= threshold,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Issue #17353: a varbind was compared as text only, so none was ever above or below a
    /// number, and 42 was not equal to 42.0.
    #[test]
    fn a_value_that_is_a_number_is_compared_as_one() {
        for (value, ft, asked, is_met) in [
            ("42", filter_type::GREATER_THAN, json!("9"), true),
            ("42", filter_type::GREATER_THAN, json!(42), false),
            ("42", filter_type::LESS_THAN, json!("100"), true),
            ("42", filter_type::LESS_THAN, json!("9"), false),
            (
                "42",
                filter_type::GREATER_THAN_OR_EQUAL_TO,
                json!("42"),
                true,
            ),
            ("42", filter_type::LESS_THAN_OR_EQUAL_TO, json!(42), true),
            ("42", filter_type::EQUAL_TO, json!("42.0"), true),
            ("42", filter_type::NOT_EQUAL_TO, json!("42.0"), false),
            ("-3", filter_type::LESS_THAN, json!(0), true),
            ("-3", filter_type::EQUAL_TO, json!("-3.0"), true),
            (
                "18446744073709551615",
                filter_type::GREATER_THAN,
                json!("18446744073709549568"),
                true,
            ),
            // The number a text begins with is above or below another, but the text is not it.
            ("80MHz", filter_type::GREATER_THAN, json!(40), true),
            ("80MHz", filter_type::EQUAL_TO, json!(80), false),
            ("80MHz", filter_type::NOT_EQUAL_TO, json!("80"), true),
            ("-95.5 dBm", filter_type::LESS_THAN, json!("-90"), true),
            ("4.2e1", filter_type::GREATER_THAN, json!(40), false),
            ("4.2e1", filter_type::EQUAL_TO, json!(42), false),
            // What has no number is neither above nor below one.
            ("on battery", filter_type::GREATER_THAN, json!(0), false),
            ("on battery", filter_type::LESS_THAN, json!(0), false),
            ("", filter_type::LESS_THAN, json!(1), false),
            ("", filter_type::EQUAL_TO, json!(0), false),
            ("42", filter_type::GREATER_THAN, json!("abc"), false),
            // A threshold may have its unit; what else follows a number makes it none.
            ("42", filter_type::GREATER_THAN, json!("40%"), true),
            ("42", filter_type::GREATER_THAN, json!("40 °C"), true),
            ("42", filter_type::LESS_THAN, json!("80MHz"), true),
            ("42", filter_type::GREATER_THAN, json!("0x20"), true),
            ("42", filter_type::GREATER_THAN, json!("1,000"), false),
            ("42", filter_type::GREATER_THAN, json!("1 000"), false),
            ("42", filter_type::GREATER_THAN, json!("1.3.6.1"), false),
        ] {
            let met = SnmpValue::of_text(value).meets(ft, Some(&asked));
            assert_eq!(met, is_met, "{value:?} {ft} {asked}");
        }
    }

    /// The blanks a person typed around a value are not part of it, and capitals count.
    #[test]
    fn a_text_is_compared_as_written() {
        let text = "UPS on battery";
        for (value, ft, asked, is_met) in [
            ("42", filter_type::EQUAL_TO, " 42 ", true),
            ("42", filter_type::CONTAINS, " 42 ", true),
            ("42", extra_filter_type::STARTS_WITH, " 42 ", true),
            (text, filter_type::EQUAL_TO, "UPS on battery ", true),
            (text, filter_type::EQUAL_TO, "on battery", false),
            (text, filter_type::NOT_EQUAL_TO, "on battery", true),
            (text, filter_type::CONTAINS, "on battery", true),
            (text, filter_type::CONTAINS, "ON BATTERY", false),
            (text, filter_type::NOT_CONTAINS, "ON BATTERY", true),
            (text, filter_type::NOT_CONTAINS, "battery", false),
            (text, extra_filter_type::STARTS_WITH, "UPS", true),
            (text, extra_filter_type::STARTS_WITH, "on", false),
            (text, extra_filter_type::ENDS_WITH, "battery", true),
            (text, extra_filter_type::ENDS_WITH, "UPS", false),
        ] {
            let met = SnmpValue::of_text(value).meets(ft, Some(&json!(asked)));
            assert_eq!(met, is_met, "{value:?} {ft} {asked:?}");
        }
    }

    #[test]
    fn a_filter_that_names_nothing_is_met_by_nothing_but_asks_for_a_value() {
        for asked in [None, Some(json!(null)), Some(json!(" "))] {
            for ft in [
                filter_type::EQUAL_TO,
                filter_type::NOT_EQUAL_TO,
                filter_type::CONTAINS,
                filter_type::NOT_CONTAINS,
                filter_type::GREATER_THAN,
            ] {
                for value in ["42", ""] {
                    let met = SnmpValue::of_text(value).meets(ft, asked.as_ref());
                    assert!(!met, "{value:?} {ft} {asked:?}");
                }
            }
        }
        for (value, is_empty) in [("", true), (" \t", true), ("0", false)] {
            let value = SnmpValue::of_text(value);
            assert_eq!(value.meets(extra_filter_type::IS_EMPTY, None), is_empty);
            assert_eq!(
                value.meets(extra_filter_type::IS_NOT_EMPTY, None),
                !is_empty
            );
        }
    }

    /// A tunnel's status that came as 0 and is shown as "inactive".
    #[test]
    fn a_value_is_what_it_came_as_and_what_it_is_shown_as() {
        let status = SnmpValue {
            raw: "0",
            display: "inactive",
            number: Some(0.0),
        };
        let meets = |ft: &str, asked: Value| status.meets(ft, Some(&asked));
        assert!(meets(filter_type::EQUAL_TO, json!("inactive")));
        assert!(meets(filter_type::EQUAL_TO, json!(0)));
        assert!(meets(filter_type::CONTAINS, json!("active")));
        assert!(meets(filter_type::NOT_EQUAL_TO, json!("active")));
        assert!(!meets(filter_type::NOT_EQUAL_TO, json!("inactive")));
        assert!(!meets(filter_type::NOT_CONTAINS, json!("active")));
        assert!(meets(filter_type::LESS_THAN, json!(1)));
        assert!(!status.meets(extra_filter_type::IS_EMPTY, None));
    }
}
