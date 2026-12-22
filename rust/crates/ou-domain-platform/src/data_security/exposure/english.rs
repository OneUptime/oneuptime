//! The assessment in English, for OneUptime AI's facts and an export (the "same, in English"
//! section of Node's `Types/DataSecurity/ExposureAssessment.ts`, and `formatBytesInEnglish` of
//! `Types/DataSecurity/AccessLogReads.ts`, at `9d77202ce4e`). Pure.

use super::breach_laws::{BreachDeadlineStart, BreachDeadlineUnit, BreachLawRule, BreachPlace};
use super::obligations::{Check, CheckKind};
use ou_notifications::email_words::with_meaning_key_as_its_word;

/// `NO_BREAK_SPACE`: between a size and its unit, so a line never breaks between them.
const NO_BREAK_SPACE: char = '\u{a0}';

fn plural(count: u32, one: &str, other: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { other })
}

/// `describeBreachDeadlineInEnglish`: a deadline's length - "72 hours", "3 business days",
/// "without undue delay" - and what it counts from.
pub fn describe_breach_deadline_in_english(rule: &BreachLawRule) -> String {
    let amount = rule.deadline.amount.unwrap_or(0);
    let length = match rule.deadline.unit {
        BreachDeadlineUnit::Hours => plural(amount, "hour", "hours"),
        BreachDeadlineUnit::CalendarDays => plural(amount, "calendar day", "calendar days"),
        BreachDeadlineUnit::BusinessDays => plural(amount, "business day", "business days"),
        BreachDeadlineUnit::WithoutUndueDelay => return "without undue delay".to_string(),
        BreachDeadlineUnit::WithoutUnreasonableDelay => {
            return "in the most expedient time possible and without unreasonable delay".to_string()
        }
        // The notices to the data's owner (#11427).
        BreachDeadlineUnit::Immediately => return "immediately".to_string(),
        BreachDeadlineUnit::AsSoonAsPracticable => return "as soon as practicable".to_string(),
        BreachDeadlineUnit::NoFixedTime => return "no fixed time".to_string(),
    };
    match rule.deadline.start {
        BreachDeadlineStart::PeopleNotified if amount == 0 => {
            "when the people are notified".to_string()
        }
        BreachDeadlineStart::PeopleNotified => format!("{length} after the people are notified"),
        BreachDeadlineStart::EndOfCalendarYear => {
            format!("{length} after the end of the calendar year it was found in")
        }
        BreachDeadlineStart::Found => format!("{length} from when it was found"),
    }
}

/// `describeBreachPlaceInEnglish`: a place in the table's own words, a key that names its
/// meaning as its word ("Georgia", the US state).
pub fn describe_breach_place_in_english(place: BreachPlace) -> &'static str {
    with_meaning_key_as_its_word(place.words())
}

/// `describeBreachCheckInEnglish`: what a person still checks, in English; "" for nothing.
pub fn describe_breach_check_in_english(check: &Check) -> String {
    match check.kind {
        CheckKind::Condition => check
            .condition
            .map(|condition| condition.words().to_string())
            .unwrap_or_default(),
        CheckKind::PeopleLiveIn => format!(
            "If any of the people live in {}.",
            check
                .places
                .iter()
                .flatten()
                .map(|place| describe_breach_place_in_english(*place))
                .collect::<Vec<_>>()
                .join(" or ")
        ),
        CheckKind::PeopleCount => match check.threshold {
            Some(threshold) if threshold.is_more_than => {
                format!("If it affects more than {} people.", threshold.count)
            }
            Some(threshold) => format!("If it affects {} or more people.", threshold.count),
            None => String::new(),
        },
        CheckKind::FewerPeopleThan => {
            format!("If it affects fewer than {} people.", check.count.unwrap_or(0))
        }
        CheckKind::HeldWithNames => "If the numbers were held with people's names: no names were found, but scans can miss them.".to_string(),
        CheckKind::ReadFromOutside => "If the store's access logs show the data was read from outside your accounts.".to_string(),
    }
}

/// `toLocaleString("en-US", { maximumFractionDigits: 2 })` of an amount with at most two
/// decimals: grouped by thousands, no trailing zero.
fn english_amount(amount: f64) -> String {
    let fixed = format!("{amount:.2}");
    let (whole, fraction) = fixed.split_once('.').unwrap_or((fixed.as_str(), ""));
    let fraction = fraction.trim_end_matches('0');
    let digits: Vec<char> = whole.chars().collect();
    let mut grouped = String::new();
    for (index, digit) in digits.iter().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(*digit);
    }
    if fraction.is_empty() {
        grouped
    } else {
        format!("{grouped}.{fraction}")
    }
}

/// `formatBytesInEnglish`: a size as the card draws it ("2.1 GB"), so OneUptime AI and an
/// export are told the number a person reads.
#[allow(clippy::cast_precision_loss)]
pub fn format_bytes_in_english(bytes: u64) -> String {
    // As JavaScript holds it: a double.
    let gigabytes = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    if gigabytes == 0.0 || gigabytes >= 1.0 {
        return format!(
            "{}{NO_BREAK_SPACE}GB",
            english_amount((gigabytes * 100.0).round() / 100.0)
        );
    }
    let megabytes = gigabytes * 1024.0;
    if megabytes >= 1.0 {
        return format!(
            "{}{NO_BREAK_SPACE}MB",
            english_amount((megabytes * 10.0).round() / 10.0)
        );
    }
    format!(
        "{}{NO_BREAK_SPACE}KB",
        english_amount(((megabytes * 1024.0 * 10.0).round() / 10.0).max(0.1))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::exposure::breach_laws::{
        breach_law_rule, BreachCondition, BreachLawId, BreachPeopleThreshold, BREACH_LAW_RULES,
    };

    fn rule(id: BreachLawId) -> &'static BreachLawRule {
        match breach_law_rule(id) {
            Some(rule) => rule,
            None => &BREACH_LAW_RULES[0],
        }
    }

    #[test]
    fn a_deadline_is_said_as_node_says_it() {
        // GDPR Article 33: 72 hours from when it was found.
        assert_eq!(
            describe_breach_deadline_in_english(rule(BreachLawId::GdprAuthority)),
            "72 hours from when it was found"
        );
        let words: Vec<String> = BREACH_LAW_RULES
            .iter()
            .map(describe_breach_deadline_in_english)
            .collect();
        assert!(words.iter().all(|words| !words.is_empty()));
        assert!(words.iter().any(|words| words == "without undue delay"));
        assert!(words
            .iter()
            .any(|words| words.ends_with("business days from when it was found")));
    }

    #[test]
    fn a_place_and_a_check_are_said_in_english() {
        assert_eq!(
            describe_breach_place_in_english(BreachPlace::Georgia),
            "Georgia"
        );
        assert_eq!(
            describe_breach_place_in_english(BreachPlace::Eea),
            "the EU or EEA"
        );
        let check = |kind: CheckKind| Check {
            kind,
            condition: None,
            places: None,
            threshold: None,
            count: None,
        };
        assert_eq!(
            describe_breach_check_in_english(&Check {
                places: Some(vec![BreachPlace::Georgia, BreachPlace::Eea]),
                ..check(CheckKind::PeopleLiveIn)
            }),
            "If any of the people live in Georgia or the EU or EEA."
        );
        assert_eq!(
            describe_breach_check_in_english(&Check {
                threshold: Some(BreachPeopleThreshold {
                    count: 500,
                    is_more_than: true
                }),
                ..check(CheckKind::PeopleCount)
            }),
            "If it affects more than 500 people."
        );
        assert_eq!(
            describe_breach_check_in_english(&Check {
                threshold: Some(BreachPeopleThreshold {
                    count: 1000,
                    is_more_than: false
                }),
                ..check(CheckKind::PeopleCount)
            }),
            "If it affects 1000 or more people."
        );
        assert_eq!(
            describe_breach_check_in_english(&check(CheckKind::PeopleCount)),
            ""
        );
        assert_eq!(
            describe_breach_check_in_english(&check(CheckKind::Condition)),
            ""
        );
        assert_eq!(
            describe_breach_check_in_english(&Check {
                condition: Some(BreachCondition::RiskToPeople),
                ..check(CheckKind::Condition)
            }),
            BreachCondition::RiskToPeople.words()
        );
        assert_eq!(
            describe_breach_check_in_english(&Check {
                count: Some(250),
                ..check(CheckKind::FewerPeopleThan)
            }),
            "If it affects fewer than 250 people."
        );
    }

    #[test]
    fn a_size_is_said_as_the_card_draws_it() {
        let nbsp = NO_BREAK_SPACE;
        assert_eq!(format_bytes_in_english(0), format!("0{nbsp}GB"));
        assert_eq!(format_bytes_in_english(512), format!("0.5{nbsp}KB"));
        assert_eq!(format_bytes_in_english(10), format!("0.1{nbsp}KB"));
        assert_eq!(
            format_bytes_in_english(3 * 1024 * 1024 / 2),
            format!("1.5{nbsp}MB")
        );
        assert_eq!(
            format_bytes_in_english(2_254_857_830),
            format!("2.1{nbsp}GB")
        );
        assert_eq!(
            format_bytes_in_english(1_500 * 1024 * 1024 * 1024),
            format!("1,500{nbsp}GB")
        );
        assert_eq!(english_amount(1_234_567.891), "1,234,567.89");
        assert_eq!(english_amount(999.0), "999");
    }
}
