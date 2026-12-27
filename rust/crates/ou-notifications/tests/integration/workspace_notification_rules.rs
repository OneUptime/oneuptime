//! How the conditions of workspace notification rules and scheduled summaries compare, as Node's
//! `NotificationRuleConditionMatch.doesConditionMatch` did.

use ou_notifications::rules::{does_condition_value_match, ConditionType, ConditionValue};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

/// Whether a list of values matches a list of condition values.
fn matches(record: &[&str], condition: ConditionType, filter: &[&str]) -> bool {
    holds(list(record), condition, list(filter))
}

#[test]
fn a_blank_value_equals_a_blank_condition_and_no_word() {
    assert!(matches(&[""], ConditionType::EqualTo, &[""]));
    assert!(!matches(&[""], ConditionType::EqualTo, &["a"]));
}

/// One text, as Node's rules hold a title or a severity's id.
fn text(value: &str) -> Option<ConditionValue> {
    Some(ConditionValue::Text(value.to_owned()))
}

/// A list of texts, as Node's rules hold label ids.
fn list(values: &[&str]) -> Option<ConditionValue> {
    Some(ConditionValue::List(strings(values)))
}

fn holds(
    value: Option<ConditionValue>,
    condition: ConditionType,
    filter: Option<ConditionValue>,
) -> bool {
    does_condition_value_match(value.as_ref(), condition, filter.as_ref())
}

#[test]
fn a_record_without_a_severity_meets_no_condition() {
    // Node's doesConditionMatch holds nothing of a missing value.
    for condition in [
        ConditionType::EqualTo,
        ConditionType::GreaterThan,
        ConditionType::NotEqualTo,
        ConditionType::IsEmpty,
        ConditionType::IsNotEmpty,
    ] {
        assert!(
            !holds(None, condition, list(&["sev-critical"])),
            "{condition:?}"
        );
    }
}

#[test]
fn not_equal_to_holds_unless_every_value_is_one_of_the_conditions() {
    assert!(!holds(
        text("sev-critical"),
        ConditionType::NotEqualTo,
        text("sev-critical")
    ));
    assert!(holds(
        text("sev-minor"),
        ConditionType::NotEqualTo,
        text("sev-critical")
    ));
    assert!(!holds(
        list(&["label-a", "label-b"]),
        ConditionType::NotEqualTo,
        list(&["label-a", "label-b", "label-c"])
    ));
    assert!(holds(
        list(&["label-a", "label-z"]),
        ConditionType::NotEqualTo,
        list(&["label-a", "label-b"])
    ));
    // A text is never equal to a list.
    assert!(holds(
        text("label-a"),
        ConditionType::NotEqualTo,
        list(&["label-a"])
    ));
}

#[test]
fn two_numbers_compare_as_numbers() {
    assert!(matches(&["10"], ConditionType::GreaterThan, &["9"]));
    assert!(matches(&["7"], ConditionType::EqualTo, &["07"]));
    assert!(matches(
        &["2.5"],
        ConditionType::LessThanOrEqualTo,
        &["2.50"]
    ));
    assert!(matches(&[" 7\n"], ConditionType::EqualTo, &["7"]));
}

#[test]
fn anything_else_compares_as_text_letter_case_included() {
    // "10" against "9a" is no comparison of numbers, and as text "1" sorts first.
    assert!(!matches(&["10"], ConditionType::GreaterThan, &["9a"]));
    assert!(matches(&["beta"], ConditionType::GreaterThan, &["alpha"]));
    assert!(matches(&["alpha"], ConditionType::LessThan, &["beta"]));
    assert!(!matches(&["beta"], ConditionType::LessThan, &["alpha"]));
    assert!(matches(
        &["beta"],
        ConditionType::GreaterThanOrEqualTo,
        &["beta"]
    ));
    assert!(!matches(
        &["alpha"],
        ConditionType::GreaterThanOrEqualTo,
        &["beta"]
    ));
    assert!(matches(
        &["alpha"],
        ConditionType::LessThanOrEqualTo,
        &["alpha"]
    ));
    assert!(!matches(
        &["beta"],
        ConditionType::LessThanOrEqualTo,
        &["alpha"]
    ));
    assert!(matches(&["Zebra"], ConditionType::LessThan, &["apple"]));
}

#[test]
fn a_comparison_holds_for_every_value_against_every_condition_value() {
    assert!(matches(
        &["5", "6"],
        ConditionType::GreaterThan,
        &["1", "4"]
    ));
    assert!(!matches(&["5", "3"], ConditionType::GreaterThan, &["4"]));
}

#[test]
fn a_blank_value_is_the_number_zero_as_node_reads_it() {
    // Node's `Number("")` is 0: a blank description equals 0, and is above -1.
    assert!(matches(&[""], ConditionType::EqualTo, &["0"]));
    assert!(matches(&["   "], ConditionType::GreaterThan, &["-1"]));
    assert!(!matches(&["-5"], ConditionType::GreaterThan, &[""]));
}

#[test]
fn infinity_is_a_number_as_node_reads_it() {
    assert!(matches(
        &["+Infinity"],
        ConditionType::EqualTo,
        &["Infinity"]
    ));
    assert!(matches(&["1e400"], ConditionType::EqualTo, &["Infinity"]));
    assert!(matches(
        &["-Infinity"],
        ConditionType::LessThan,
        &["-1e308"]
    ));
}

#[test]
fn spellings_node_does_not_read_as_numbers_compare_as_text() {
    assert!(!matches(&["inf"], ConditionType::EqualTo, &["Infinity"]));
    assert!(!matches(&["-infinity"], ConditionType::LessThan, &["-1"]));
    assert!(matches(&["NaN"], ConditionType::EqualTo, &["NaN"]));
}

#[test]
fn hexadecimal_octal_and_binary_integers_are_numbers_as_node_reads_them() {
    assert!(matches(&["0x10"], ConditionType::EqualTo, &["16"]));
    assert!(matches(&["0XfF"], ConditionType::EqualTo, &["255"]));
    assert!(matches(&["0o17"], ConditionType::EqualTo, &["15"]));
    assert!(matches(&["0B101"], ConditionType::GreaterThan, &["4"]));
    // Signed, without digits or with a digit of another base, they are text.
    assert!(!matches(&["-0x10"], ConditionType::EqualTo, &["-16"]));
    assert!(!matches(&["0x"], ConditionType::EqualTo, &["0"]));
    assert!(!matches(&["0b12"], ConditionType::GreaterThan, &["1"]));
}

#[test]
fn white_space_around_a_number_is_javascripts() {
    // A byte order mark is white space to JavaScript; a next-line character is not.
    assert!(matches(&["\u{feff}7"], ConditionType::EqualTo, &["7"]));
    assert!(!matches(&["\u{85}7"], ConditionType::EqualTo, &["7"]));
}

#[test]
fn not_contains_holds_when_no_value_holds_a_condition_value() {
    assert!(matches(
        &["API down"],
        ConditionType::NotContains,
        &["db", "disk"]
    ));
    assert!(!matches(
        &["API down"],
        ConditionType::NotContains,
        &["db", "API"]
    ));
}

#[test]
fn a_value_is_empty_when_blank_and_a_missing_one_is_neither() {
    assert!(holds(text(""), ConditionType::IsEmpty, list(&[])));
    assert!(holds(list(&[]), ConditionType::IsEmpty, list(&[])));
    assert!(!holds(list(&[""]), ConditionType::IsEmpty, list(&[])));
    assert!(!holds(text("Disk full"), ConditionType::IsEmpty, list(&[])));
    assert!(!holds(text(""), ConditionType::IsNotEmpty, list(&[])));
    assert!(!holds(None, ConditionType::IsEmpty, list(&[])));
    assert!(!holds(None, ConditionType::IsNotEmpty, list(&[])));
}
