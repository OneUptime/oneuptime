//! The Transform Data step, as Node's `TransformData.ts` runs it: one small
//! change to one value (a default, a date format, a regular expression, a
//! replacement, a split or join, a change of case, a trim).
//!
//! A regular expression is JavaScript's, as everywhere people write one
//! (`ou_model_hooks::linear_pattern`), but an empty match never splits a
//! character, where Node's engine moves on one UTF-16 unit.

use ou_config::js_json::{JsObject, JsValue};
use ou_config::{TextRoom, TextTooLong};
use ou_model_hooks::linear_pattern::{
    describe_pattern_problem_reason, linear_regexp, linear_regexp_with_groups, LinearRefusal,
    DEFAULT_MAX_STEPS,
};
use ou_sandbox::js::date;

use crate::components::{
    ComponentRunOutcome, TRANSFORM_MAX_REGEX_INPUT_LEN, TRANSFORM_MAX_REGEX_PATTERN_LEN,
};
use crate::js;
use crate::json_tolerant::parse_tolerant;
use crate::step_log::StepLog;

/// What a part of a split text counts for beside its text.
const PART: usize = 96;

fn success(result: impl Into<JsValue>, matched: bool) -> ComponentRunOutcome {
    let values = [
        ("result", result.into()),
        ("matched", JsValue::Bool(matched)),
    ];
    ComponentRunOutcome::ok("success", JsObject::from(values))
}

fn failure(result: impl Into<JsValue>, error: String) -> ComponentRunOutcome {
    let values = [
        ("result", result.into()),
        ("matched", JsValue::Bool(false)),
        ("error", error.into()),
    ];
    ComponentRunOutcome::ok("error", JsObject::from(values))
}

/// `isEmptyValue`: nothing, blank text or an empty list. An object, even an
/// empty one, is a value.
fn is_empty_value(value: Option<&JsValue>) -> bool {
    match value {
        None | Some(JsValue::Null) => true,
        Some(JsValue::String(text)) => js::js_trim(text).is_empty(),
        Some(JsValue::Array(items)) => items.is_empty(),
        Some(_) => false,
    }
}

/// `NUMERIC_STRING_PATTERN`: `^-?\d+(\.\d+)?$`.
fn is_numeric_text(text: &str) -> bool {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (unsigned, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    digits(whole) && fraction.is_none_or(digits)
}

/// A number as a date: seconds when under 1e11, else milliseconds.
fn date_from_number(value: f64) -> f64 {
    let is_seconds = value.abs() < 1e11;
    date::time_clip(if is_seconds { value * 1000.0 } else { value })
}

/// `parseDateInput`: milliseconds since 1970 for a number, numeric text or
/// the text of a date; NaN for anything else.
fn parse_date_input(value: &JsValue) -> f64 {
    match value {
        JsValue::Number(number) => date_from_number(*number),
        JsValue::String(text) => {
            let text = js::js_trim(text);
            if is_numeric_text(text) {
                date_from_number(js::string_to_number(text))
            } else {
                date::parse(text)
            }
        }
        _ => f64::NAN,
    }
}

/// `formatDateValue`; `None` for NaN.
fn format_date_value(ms: f64, format: &str) -> Option<JsValue> {
    let iso = date::iso_string(ms)?;
    Some(match format {
        "date-only" => iso[..10].into(),
        "time-only" => iso[11..19].into(),
        "utc" => date::utc_string(ms).into(),
        "unix-seconds" => JsValue::Number((ms / 1000.0).floor()),
        "unix-ms" => JsValue::Number(ms),
        _ => iso.into(),
    })
}

/// What a step says whose pattern was built to take longer than a text's length allows.
const TOO_MUCH_WORK: &str =
    "The pattern needed more work to find every match than this text's length allows.";

/// Fails the step as Node's does when its engine throws: logged, and on the error port.
fn pattern_failure(problem: String, logs: &mut StepLog) -> ComponentRunOutcome {
    logs.push(format!("Transform Data failed: {problem}"));
    failure("", problem)
}

/// The same for a pattern that does not run, with the reason in JavaScript's words, or what to
/// write instead.
fn refused_pattern(
    pattern: &str,
    flags: &str,
    refusal: LinearRefusal,
    logs: &mut StepLog,
) -> ComponentRunOutcome {
    let problem = match refusal {
        LinearRefusal::Syntax(reason) => {
            format!("Invalid regular expression: /{pattern}/{flags}: {reason}")
        }
        LinearRefusal::Problem(reason) => {
            format!("This pattern {}", describe_pattern_problem_reason(reason))
        }
    };
    pattern_failure(problem, logs)
}

fn regex_extract(
    args: &JsObject,
    input: Option<&JsValue>,
    logs: &mut StepLog,
) -> ComponentRunOutcome {
    let pattern = js::truthy_to_string(args.get("pattern"));
    if pattern.is_empty() {
        return failure("", "Regular Expression Pattern is required.".to_string());
    }
    if js::utf16_len(&pattern) > TRANSFORM_MAX_REGEX_PATTERN_LEN {
        return failure(
            "",
            format!("Regular Expression Pattern cannot exceed {TRANSFORM_MAX_REGEX_PATTERN_LEN} characters."),
        );
    }
    let text = js::to_text(input);
    if js::utf16_len(&text) > TRANSFORM_MAX_REGEX_INPUT_LEN {
        return failure(
            "",
            format!("Input Value cannot exceed {TRANSFORM_MAX_REGEX_INPUT_LEN} characters for regex extraction."),
        );
    }
    let regex = match linear_regexp_with_groups(&pattern, DEFAULT_MAX_STEPS) {
        Ok(regex) => regex,
        Err(refusal) => return refused_pattern(&pattern, "", refusal, logs),
    };
    let groups = match regex.first_match(&text) {
        Ok(Some(groups)) => groups,
        Ok(None) => return success("", false),
        Err(_) => return pattern_failure(TOO_MUCH_WORK.to_string(), logs),
    };
    // `Number(group)` when one is given; a whole number of 0 or more picks
    // that group, anything else the first group if there is one.
    let requested = args
        .get("group")
        .filter(|group| !group.is_null() && !js::js_trim(&js::value_to_string(group)).is_empty())
        .map(js::value_to_number)
        .filter(|group| group.fract() == 0.0 && *group >= 0.0);
    let group = match requested {
        Some(group) => group as usize,
        None => usize::from(groups.len() > 1),
    };
    let found = groups.get(group).copied().flatten();
    let result = found.map_or("", |(start, end)| &text[start..end]);
    success(result, true)
}

fn replace(
    args: &JsObject,
    input: Option<&JsValue>,
    logs: &mut StepLog,
    room: &TextRoom,
) -> Result<ComponentRunOutcome, TextTooLong> {
    let search = js::truthy_to_string(args.get("search"));
    let replacement = js::to_string_unless_null(args.get("replacement")).unwrap_or_default();
    let use_regex = js::truthy_to_string(args.get("use-regex")).to_lowercase() == "true";
    let text = js::to_text(input);
    if search.is_empty() {
        let no_search = "Find Text or Pattern is required.";
        return Ok(failure(text, no_search.to_string()));
    }
    if !use_regex {
        let found = text.matches(&search).count();
        room.take(found.saturating_mul(replacement.len()))?;
        return Ok(success(text.replace(&search, &replacement), found > 0));
    }
    if js::utf16_len(&search) > TRANSFORM_MAX_REGEX_PATTERN_LEN {
        return Ok(failure(
            text,
            format!("Pattern cannot exceed {TRANSFORM_MAX_REGEX_PATTERN_LEN} characters."),
        ));
    }
    if js::utf16_len(&text) > TRANSFORM_MAX_REGEX_INPUT_LEN {
        return Ok(failure(
            text,
            format!("Input Value cannot exceed {TRANSFORM_MAX_REGEX_INPUT_LEN} characters for regex replace."),
        ));
    }
    let regex = match linear_regexp(&search, "g") {
        Ok(regex) => regex,
        Err(refusal) => return Ok(refused_pattern(&search, "g", refusal, logs)),
    };
    let Ok(found) = regex.match_ranges(&text) else {
        return Ok(pattern_failure(TOO_MUCH_WORK.to_string(), logs));
    };
    if found.is_empty() {
        return Ok(success(text, false));
    }
    // The replacement is used as it is: Node hands it over through a
    // function, so `$1` is not expanded.
    room.take(found.len().saturating_mul(replacement.len()))?;
    let mut replaced = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in found {
        replaced.push_str(&text[last..start]);
        replaced.push_str(&replacement);
        last = end;
    }
    replaced.push_str(&text[last..]);
    Ok(success(replaced, true))
}

/// `toArrayForJoin`: a list, a list written as JSON, or one value; nothing
/// and blank text are no values.
fn to_array_for_join(value: Option<&JsValue>) -> Vec<JsValue> {
    match value {
        None | Some(JsValue::Null) => Vec::new(),
        Some(JsValue::Array(items)) => items.clone(),
        Some(JsValue::String(text)) if js::js_trim(text).is_empty() => Vec::new(),
        // Not read through for a list, however long it is.
        Some(JsValue::String(text)) if !js::js_trim(text).starts_with(['[', '/']) => {
            vec![text.as_str().into()]
        }
        Some(JsValue::String(text)) => match parse_tolerant(js::js_trim(text)) {
            Ok(JsValue::Array(items)) => items,
            _ => vec![text.as_str().into()],
        },
        Some(other) => vec![other.clone()],
    }
}

/// `value?.toString()` unless that is "", else `default`, with `\n`, `\r`
/// and `\t` written out read as the characters.
fn delimiter(value: Option<&JsValue>, default: &str) -> String {
    let raw = js::to_string_unless_null(value)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| default.to_string());
    js::unescape_delimiter(&raw)
}

/// Runs the Transform Data step.
pub(crate) fn run_transform_data(
    args: &JsObject,
    logs: &mut StepLog,
    room: &TextRoom,
) -> ComponentRunOutcome {
    transform_data(args, logs, room)
        .unwrap_or_else(|too_long| failure("", format!("The result comes to {too_long}.")))
}

/// The step, with `room` for the text it makes.
fn transform_data(
    args: &JsObject,
    logs: &mut StepLog,
    room: &TextRoom,
) -> Result<ComponentRunOutcome, TextTooLong> {
    let operation = js::to_string_unless_null(args.get("operation"))
        .map(|text| js::js_trim(&text).to_lowercase())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "default".to_string());
    let input = args.get("input");
    Ok(match operation.as_str() {
        "default" => {
            let has_value = !is_empty_value(input);
            let result = match input {
                Some(value) if has_value => value.clone(),
                _ => args
                    .get("fallback")
                    .filter(|fallback| !fallback.is_null())
                    .cloned()
                    .unwrap_or_else(|| "".into()),
            };
            success(result, has_value)
        }
        "format-date" => {
            let format = js::to_string_unless_null(args.get("date-format"))
                .map(|text| js::js_trim(&text).to_lowercase())
                .unwrap_or_default();
            match format_date_value(input.map_or(f64::NAN, parse_date_input), &format) {
                Some(written) => success(written, true),
                None => {
                    let no_date = "Input Value could not be parsed as a valid date.";
                    failure("", no_date.to_string())
                }
            }
        }
        "regex-extract" => regex_extract(args, input, logs),
        "replace" => replace(args, input, logs, room)?,
        "split" => {
            let text = js::to_text(input);
            let delimiter = delimiter(args.get("delimiter"), ",");
            let mut parts = Vec::new();
            for part in text.split(delimiter.as_str()).filter(|_| !text.is_empty()) {
                room.take(PART)?;
                parts.push(js::js_trim(part).into());
            }
            let has_parts = !parts.is_empty();
            success(JsValue::Array(parts), has_parts)
        }
        "join" => {
            let list = to_array_for_join(input);
            let delimiter = delimiter(args.get("join-delimiter"), ", ");
            let joined = js::join_texts(&list, &delimiter, room)?;
            success(joined, !list.is_empty())
        }
        "lowercase" => {
            let text = js::to_text(input);
            success(text.to_lowercase(), !text.is_empty())
        }
        "uppercase" => {
            let text = js::to_text(input);
            success(text.to_uppercase(), !text.is_empty())
        }
        "trim" => {
            let text = js::to_text(input);
            success(js::js_trim(&text), !text.is_empty())
        }
        other => failure("", format!("Unsupported transform operation: {other}")),
    })
}

#[cfg(test)]
mod tests {
    //! Expected values are what Node's Transform Data step returns for the
    //! same arguments (run with the server's time zone, UTC).

    use super::*;
    use serde_json::{json, Map, Value};

    /// The port, values and log of one run.
    fn transform(args: Value) -> (String, Value, Vec<String>) {
        let mut logs = StepLog::default();
        let args: Map<String, Value> = args.as_object().cloned().unwrap_or_default();
        let room = TextRoom::of_megabytes(1);
        let outcome = run_transform_data(&args.into(), &mut logs, &room);
        (
            outcome.execute_port,
            outcome.return_values.into(),
            logs.to_vec(),
        )
    }

    /// Runs each case and checks the result, `matched` and port it gives.
    fn check_results(cases: &[(Value, Value, bool)]) {
        let actual: Vec<_> = cases
            .iter()
            .map(|(args, _, _)| {
                let (port, values, _) = transform(args.clone());
                (port, values["result"].clone(), values["matched"].clone())
            })
            .collect();
        let expected: Vec<_> = cases
            .iter()
            .map(|(_, result, matched)| ("success".to_string(), result.clone(), json!(matched)))
            .collect();
        assert_eq!(actual, expected);
    }

    /// Runs each case and checks the error it gives and the result it keeps.
    fn check_failures(cases: &[(Value, Value, &str)]) {
        let actual: Vec<_> = cases
            .iter()
            .map(|(args, _, _)| transform(args.clone()).1)
            .collect();
        let expected: Vec<_> = cases
            .iter()
            .map(|(_, result, error)| json!({ "result": result, "matched": false, "error": error }))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn default_falls_back_only_for_nothing_blank_text_or_an_empty_list() {
        let default =
            |input: Value| json!({ "operation": "default", "input": input, "fallback": "fb" });
        check_results(&[
            (json!({}), json!(""), false),
            (json!({ "fallback": 0 }), json!(0), false),
            (json!({ "input": "", "fallback": null }), json!(""), false),
            (default(json!("  ")), json!("fb"), false),
            (default(json!([])), json!("fb"), false),
            (default(Value::Null), json!("fb"), false),
            (default(json!({})), json!({}), true),
            (default(json!(0)), json!(0), true),
            (default(json!(false)), json!(false), true),
            (
                default(json!("{{local.variables.x}}")),
                json!("{{local.variables.x}}"),
                true,
            ),
            (
                json!({ "operation": " DEFAULT ", "input": "v" }),
                json!("v"),
                true,
            ),
            (json!({ "operation": [] }), json!(""), false),
        ]);
    }

    #[test]
    fn what_the_result_comes_to_has_a_limit() {
        let long = "x".repeat(100_000);
        let commas = ",".repeat(50_000);
        let made = |args: Value| {
            let args = args.as_object().cloned().unwrap_or_default();
            transform_data(
                &args.into(),
                &mut StepLog::default(),
                &TextRoom::of_megabytes(1),
            )
            .is_ok()
        };
        let replace = |input: &str, by_pattern: bool| {
            json!({
                "operation": "replace", "input": input, "search": "a", "replacement": long,
                "use-regex": by_pattern,
            })
        };
        for by_pattern in [false, true] {
            assert!(made(replace("aaaaaaaaaab", by_pattern)));
            assert!(!made(replace("aaaaaaaaaaa", by_pattern)));
        }
        assert!(!made(json!({ "operation": "split", "input": commas })));
        let join = |items: usize| json!({ "operation": "join", "input": vec![1; items], "join-delimiter": long });
        assert!(made(join(11)));
        assert!(!made(join(12)));
    }

    #[test]
    fn an_operation_it_does_not_know_fails() {
        check_failures(&[
            (
                json!({ "operation": 5 }),
                json!(""),
                "Unsupported transform operation: 5",
            ),
            (
                json!({ "operation": "nope" }),
                json!(""),
                "Unsupported transform operation: nope",
            ),
        ]);
    }

    #[test]
    fn dates_are_read_as_node_reads_them() {
        let iso = |input: Value| json!({ "operation": "format-date", "input": input });
        check_results(&[
            (iso(json!(0)), json!("1970-01-01T00:00:00.000Z"), true),
            (iso(json!(1.5)), json!("1970-01-01T00:00:01.500Z"), true),
            (iso(json!(-1.5)), json!("1969-12-31T23:59:58.500Z"), true),
            (
                iso(json!(99_999_999_999_i64)),
                json!("5138-11-16T09:46:39.000Z"),
                true,
            ),
            (iso(json!(1e11)), json!("1973-03-03T09:46:40.000Z"), true),
            (
                iso(json!(8.64e15)),
                json!("+275760-09-13T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!(-8.64e15)),
                json!("-271821-04-20T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!(" 1700000000 ")),
                json!("2023-11-14T22:13:20.000Z"),
                true,
            ),
            (iso(json!("-12")), json!("1969-12-31T23:59:48.000Z"), true),
            (iso(json!("1.5")), json!("1970-01-01T00:00:01.500Z"), true),
            // Four digits are a number of seconds before they are a year.
            (iso(json!("2025")), json!("1970-01-01T00:33:45.000Z"), true),
            (
                iso(json!("+002025")),
                json!("2025-01-01T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!("2025-01")),
                json!("2025-01-01T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!("2025-01-02")),
                json!("2025-01-02T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!("2025-01-02Z")),
                json!("2025-01-02T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!("+002025-01-02")),
                json!("2025-01-02T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!("-000001-01-01T00:00:00Z")),
                json!("-000001-01-01T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!("2025-01-02T03:04")),
                json!("2025-01-02T03:04:00.000Z"),
                true,
            ),
            (
                iso(json!("2025-01-02 03:04:05")),
                json!("2025-01-02T03:04:05.000Z"),
                true,
            ),
            (
                iso(json!("2025-01-02t03:04:05.6z")),
                json!("2025-01-02T03:04:05.600Z"),
                true,
            ),
            (
                iso(json!("2025-01-02T03:04:05.123456789Z")),
                json!("2025-01-02T03:04:05.123Z"),
                true,
            ),
            (
                iso(json!("2025-01-02T03:04:05+02:00")),
                json!("2025-01-02T01:04:05.000Z"),
                true,
            ),
            (
                iso(json!("2025-01-02T03:04:05+0200")),
                json!("2025-01-02T01:04:05.000Z"),
                true,
            ),
            (
                iso(json!("2025-01-02T03:04:05.678+05:30")),
                json!("2025-01-01T21:34:05.678Z"),
                true,
            ),
            (
                iso(json!("2025-01-02T03:04:05-00:00")),
                json!("2025-01-02T03:04:05.000Z"),
                true,
            ),
            (
                iso(json!("2025-01-02T03:04:05+23:59")),
                json!("2025-01-01T03:05:05.000Z"),
                true,
            ),
            (
                iso(json!("2025-01-02T24:00:00Z")),
                json!("2025-01-03T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!("2025-02-31")),
                json!("2025-03-03T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!("2024-02-30")),
                json!("2024-03-01T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!("1969-12-31T23:59:59.999Z")),
                json!("1969-12-31T23:59:59.999Z"),
                true,
            ),
            (
                iso(json!("0000-01-01")),
                json!("0000-01-01T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!("9999-12-31T23:59:59.999Z")),
                json!("9999-12-31T23:59:59.999Z"),
                true,
            ),
            (
                iso(json!("+010000-01-01")),
                json!("+010000-01-01T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!("Thu, 01 Jan 1970 00:00:00 GMT")),
                json!("1970-01-01T00:00:00.000Z"),
                true,
            ),
            (
                iso(json!("Fri, 13 Dec 2024 10:00:00 +0100")),
                json!("2024-12-13T09:00:00.000Z"),
                true,
            ),
        ]);
        let unreadable = [
            Value::Null,
            json!(""),
            json!("  "),
            json!("x"),
            json!(true),
            json!({ "a": 1 }),
            json!([1]),
            json!(8.64e15 + 1.0),
            json!(1e300),
            json!("1e3"),
            json!("0x10"),
            json!("20x5"),
            json!("2025-13-01"),
            json!("2025-00-01"),
            json!("2025-01-00"),
            json!("2025-01-32"),
            json!("2025-01-02T3:04:05Z"),
            json!("2025-01-02T0304"),
            json!("2025-01-02T03:4"),
            json!("2025-01-02T03:04:5"),
            json!("2025-01-02T03:04:05.Z"),
            json!("2025-01-02T03:04+2"),
            json!("2025-01-02T03:04+02:0"),
            json!("2025-01-02T24:00:01Z"),
            json!("2025-01-02T03:60:00Z"),
            json!("2025-01-02T03:04:60Z"),
            json!("2025-01-02T03:04:05+24:00"),
            json!("2025-01-02T03:04:05+23:60"),
            json!("2025-01-02T03Z"),
            json!("2025-01-02T03:04:05Zjunk"),
            json!("+275760-09-13T00:00:00.001Z"),
            json!("-271821-04-19T23:59:59.999Z"),
            json!("10000-01-01T00:00:00Z"),
        ];
        let failures: Vec<_> = unreadable
            .into_iter()
            .map(|input| {
                (
                    iso(input),
                    json!(""),
                    "Input Value could not be parsed as a valid date.",
                )
            })
            .collect();
        check_failures(&failures);
        check_failures(&[(
            json!({ "operation": "format-date" }),
            json!(""),
            "Input Value could not be parsed as a valid date.",
        )]);
    }

    // As a person, a script or another tool writes a date: what Node made of each.
    #[test]
    fn dates_in_other_forms_are_read_as_node_reads_them() {
        let read: Vec<_> = [
            ("Dec 25, 2025", "2025-12-25T00:00:00.000Z"),
            ("December 25, 2025 10:00 PM", "2025-12-25T22:00:00.000Z"),
            ("25 Dec 2025 10:00", "2025-12-25T10:00:00.000Z"),
            ("8-Oct-94", "1994-10-08T00:00:00.000Z"),
            ("2025/12/25 10:00", "2025-12-25T10:00:00.000Z"),
            ("12/25/2025, 10:00:00 AM", "2025-12-25T10:00:00.000Z"),
            (
                "Thu Dec 25 2025 10:00:00 GMT+0000 (Coordinated Universal Time)",
                "2025-12-25T10:00:00.000Z",
            ),
            ("Thu Dec 25 10:00:00 UTC 2025", "2025-12-25T10:00:00.000Z"),
            ("2025-1", "2025-01-01T00:00:00.000Z"),
            ("2025-01-2", "2025-01-02T00:00:00.000Z"),
            ("+20250", "+020250-01-01T00:00:00.000Z"),
            ("-000000-01-01", "2001-01-01T00:00:00.000Z"),
        ]
        .into_iter()
        .map(|(input, date)| {
            let args = json!({ "operation": "format-date", "input": input });
            (args, json!(date), true)
        })
        .collect();
        check_results(&read);
    }

    #[test]
    fn dates_are_written_in_each_format() {
        let format = |input: Value, format: Value| json!({ "operation": "format-date", "input": input, "date-format": format });
        let moment = json!("2025-01-02T03:04:05.678Z");
        let far = json!("+275760-09-13T00:00:00.000Z");
        let early = json!("-000001-06-15T12:00:00Z");
        check_results(&[
            (
                format(moment.clone(), json!("iso")),
                json!("2025-01-02T03:04:05.678Z"),
                true,
            ),
            (
                format(moment.clone(), json!("date-only")),
                json!("2025-01-02"),
                true,
            ),
            (
                format(moment.clone(), json!("time-only")),
                json!("03:04:05"),
                true,
            ),
            (
                format(moment.clone(), json!(" UTC ")),
                json!("Thu, 02 Jan 2025 03:04:05 GMT"),
                true,
            ),
            (
                format(moment.clone(), json!("unix-seconds")),
                json!(1_735_787_045),
                true,
            ),
            (
                format(moment.clone(), json!("unix-ms")),
                json!(1_735_787_045_678_i64),
                true,
            ),
            (
                format(moment.clone(), json!("unknown")),
                json!("2025-01-02T03:04:05.678Z"),
                true,
            ),
            (
                format(moment, json!(5)),
                json!("2025-01-02T03:04:05.678Z"),
                true,
            ),
            (
                format(json!(-1500), json!("utc")),
                json!("Wed, 31 Dec 1969 23:35:00 GMT"),
                true,
            ),
            (
                format(json!(-1500), json!("unix-seconds")),
                json!(-1500),
                true,
            ),
            (format(json!(-1.5), json!("unix-seconds")), json!(-2), true),
            (
                format(far.clone(), json!("date-only")),
                json!("+275760-09"),
                true,
            ),
            (
                format(far.clone(), json!("time-only")),
                json!("13T00:00"),
                true,
            ),
            (
                format(far, json!("utc")),
                json!("Sat, 13 Sep 275760 00:00:00 GMT"),
                true,
            ),
            (
                format(early.clone(), json!("utc")),
                json!("Tue, 15 Jun -0001 12:00:00 GMT"),
                true,
            ),
            (
                format(early, json!("unix-ms")),
                json!(-62_184_456_000_000_i64),
                true,
            ),
            (
                format(json!(253_402_300_800_000_i64), json!("iso")),
                json!("+010000-01-01T00:00:00.000Z"),
                true,
            ),
            (
                format(json!(253_402_300_800_000_i64), json!("utc")),
                json!("Sat, 01 Jan 10000 00:00:00 GMT"),
                true,
            ),
        ]);
    }

    #[test]
    fn each_of_the_groups_of_a_long_pattern_can_be_extracted() {
        let columns: Vec<String> = (0..32).map(|n| format!("é{n}")).collect();
        let line = columns.join(",") + ",";
        let pattern = "([^,]+),".repeat(32);
        let column = |group: usize| json!({ "operation": "regex-extract", "input": line, "pattern": pattern, "group": group });
        check_results(&[
            (column(1), json!("é0"), true),
            (column(17), json!("é16"), true),
            (column(32), json!("é31"), true),
            (column(33), json!(""), true),
        ]);
    }

    /// The results are those of Node.js 26.
    #[test]
    fn a_pattern_matches_what_it_matches_in_javascript() {
        let extract = |input: &str, pattern: &str, group: Value| json!({ "operation": "regex-extract", "input": input, "pattern": pattern, "group": group });
        let replace = |input: &str, search: &str, replacement: &str| json!({ "operation": "replace", "input": input, "search": search, "replacement": replacement, "use-regex": true });
        let first = || Value::Null;
        check_results(&[
            // What comes before and after a match.
            (
                extract("Fixes INC-4711", r"(?<=INC-)\d+", first()),
                json!("4711"),
                true,
            ),
            (
                replace("card 4111111111111111", r"\d(?=\d{4})", "*"),
                json!("card ************1111"),
                true,
            ),
            (
                replace("one two", r"\b(?!two)", "|"),
                json!("|one| two|"),
                true,
            ),
            // Digits, letters and the ends of a line are ASCII's and JavaScript's.
            (extract("٣ 42", r"\d+", first()), json!("42"), true),
            (extract("café", r"\w+", first()), json!("caf"), true),
            (extract("a\u{2028}b", "a.b", first()), json!(""), false),
            (extract("x1", r"\p{L}", first()), json!(""), false),
            // A repetition forgets what the one before captured.
            (extract("aba", "(?:(a)|b)*", first()), json!("a"), true),
            (extract("ab", "(?:(a)|(b))*", first()), json!(""), true),
            (extract("ab", "(?:(a)|(b))*", json!(2)), json!("b"), true),
        ]);
    }

    #[test]
    fn regex_extract_takes_a_group_of_the_first_match() {
        let extract = |input: Value, pattern: &str, group: Option<Value>| {
            let mut args =
                json!({ "operation": "regex-extract", "input": input, "pattern": pattern });
            if let (Some(group), Some(map)) = (group, args.as_object_mut()) {
                map.insert("group".to_string(), group);
            }
            args
        };
        let ab = || json!("a-b");
        check_results(&[
            (
                extract(json!("order 1234 shipped"), "(\\d+)", None),
                json!("1234"),
                true,
            ),
            (
                extract(json!("order 1234"), "\\d+", None),
                json!("1234"),
                true,
            ),
            (extract(ab(), "(a)-(b)", Some(json!(2))), json!("b"), true),
            (
                extract(ab(), "(a)-(b)", Some(json!("0"))),
                json!("a-b"),
                true,
            ),
            (extract(ab(), "(a)-(b)", Some(json!(" "))), json!("a"), true),
            (extract(ab(), "(a)-(b)", Some(json!(-1))), json!("a"), true),
            (extract(ab(), "(a)-(b)", Some(json!(1.5))), json!("a"), true),
            (
                extract(ab(), "(a)-(b)", Some(json!({ "x": 1 }))),
                json!("a"),
                true,
            ),
            (
                extract(ab(), "(a)-(b)", Some(Value::Null)),
                json!("a"),
                true,
            ),
            (extract(ab(), "(a)-(b)", Some(json!(7))), json!(""), true),
            (extract(ab(), "(a)|(b)", Some(json!(2))), json!(""), true),
            (
                extract(
                    json!("ab, cd; ef"),
                    "((\\w)\\w)(?:[,;] ((\\w)(\\w)))+",
                    Some(json!(4)),
                ),
                json!("e"),
                true,
            ),
            (extract(json!("xyz"), "(\\d+)", None), json!(""), false),
            (extract(json!(12345.0), "\\d{3}", None), json!("123"), true),
            (
                extract(json!({ "k": "v" }), "\"k\":\"(\\w+)\"", None),
                json!("v"),
                true,
            ),
            (extract(Value::Null, "^$", None), json!(""), true),
            (extract(json!("ab"), "(?<n>b)", None), json!("b"), true),
            (
                extract(json!("abc"), &"a".repeat(256), None),
                json!(""),
                false,
            ),
        ]);
        let extract_args = |pattern: Value, input: Value| json!({ "operation": "regex-extract", "input": input, "pattern": pattern });
        check_failures(&[
            (
                extract_args(Value::Null, json!("abc")),
                json!(""),
                "Regular Expression Pattern is required.",
            ),
            (
                extract_args(json!(0), json!("abc")),
                json!(""),
                "Regular Expression Pattern is required.",
            ),
            (
                extract_args(json!("a".repeat(257)), json!("abc")),
                json!(""),
                "Regular Expression Pattern cannot exceed 256 characters.",
            ),
            (
                extract_args(json!("x"), json!("x".repeat(100_001))),
                json!(""),
                "Input Value cannot exceed 100000 characters for regex extraction.",
            ),
        ]);
    }

    #[test]
    fn a_pattern_that_does_not_run_fails_the_step_and_is_logged() {
        let refers_back = "This pattern refers back to what an earlier group matched (\\1 or \\k<name>). Patterns are run in time that grows only in line with the text they read, which a back-reference cannot do. Write the pattern without it.";
        let too_large =
            "This pattern is too large to run. Shorten it, or repeat its parts fewer times.";
        let captures = "This pattern captures a group inside a look-ahead or look-behind. Use a non-capturing group (?:...) there.";
        for (pattern, extracts, replaces) in [
            (
                "(",
                Some("Invalid regular expression: /(/: Unterminated group"),
                Some("Invalid regular expression: /(/g: Unterminated group"),
            ),
            (
                "(?i)i",
                Some("Invalid regular expression: /(?i)i/: Invalid group"),
                Some("Invalid regular expression: /(?i)i/g: Invalid group"),
            ),
            (r"(a)\1", Some(refers_back), Some(refers_back)),
            (r"(?:\w{100}){200}", Some(too_large), Some(too_large)),
            // Only an extraction reads the groups.
            ("(?=(a))a", Some(captures), None),
        ] {
            let steps = [
                (
                    json!({ "operation": "regex-extract", "input": "abc", "pattern": pattern }),
                    extracts,
                ),
                (
                    json!({ "operation": "replace", "input": "abc", "search": pattern, "use-regex": true }),
                    replaces,
                ),
            ];
            for (step, problem) in steps {
                let (port, values, logs) = transform(step);
                let Some(problem) = problem else {
                    assert_eq!(values, json!({ "result": "bc", "matched": true }));
                    continue;
                };
                assert_eq!(port, "error");
                assert_eq!(
                    values,
                    json!({ "result": "", "matched": false, "error": problem })
                );
                assert_eq!(logs, [format!("Transform Data failed: {problem}")]);
            }
        }
    }

    #[test]
    fn replace_swaps_every_occurrence_as_it_is() {
        let plain = |input: Value, search: Value, replacement: Value| json!({ "operation": "replace", "input": input, "search": search, "replacement": replacement });
        let regex = |input: &str, search: &str, replacement: &str, use_regex: Value| json!({ "operation": "replace", "input": input, "search": search, "replacement": replacement, "use-regex": use_regex });
        check_results(&[
            (
                plain(json!("a-b-c"), json!("-"), json!("+")),
                json!("a+b+c"),
                true,
            ),
            (
                plain(json!("a-b-c"), json!("x"), json!("+")),
                json!("a-b-c"),
                false,
            ),
            (plain(json!(5.0), json!("5"), Value::Null), json!(""), true),
            (
                plain(json!("a.b"), json!("."), json!(1)),
                json!("a1b"),
                true,
            ),
            (
                regex("a1b22", "\\d+", "#", json!(true)),
                json!("a#b#"),
                true,
            ),
            (
                regex("a1b22", "\\d+", "#", json!("TRUE")),
                json!("a#b#"),
                true,
            ),
            (
                regex("a1b22", "\\d+", "#", json!("yes")),
                json!("a1b22"),
                false,
            ),
            (regex("abc", "b", "", json!(["true"])), json!("ac"), true),
            (
                regex("a1b22", "(\\d)", "$1$1", json!(true)),
                json!("a$1$1b$1$1$1$1"),
                true,
            ),
            (regex("abc", "x*", "-", json!(true)), json!("-a-b-c-"), true),
            (regex("aaa", "a*", "-", json!(true)), json!("--"), true),
            (regex("abc", "\\d", "-", json!(true)), json!("abc"), false),
        ]);
        let long_text = "x".repeat(100_001);
        check_failures(&[
            (
                json!({ "operation": "replace", "input": "abc", "replacement": "+" }),
                json!("abc"),
                "Find Text or Pattern is required.",
            ),
            (
                json!({ "operation": "replace", "input": "abc", "search": 0 }),
                json!("abc"),
                "Find Text or Pattern is required.",
            ),
            (
                regex("abc", &"a".repeat(257), "", json!(true)),
                json!("abc"),
                "Pattern cannot exceed 256 characters.",
            ),
            (
                regex(&long_text, "x", "", json!(true)),
                json!(long_text),
                "Input Value cannot exceed 100000 characters for regex replace.",
            ),
        ]);
    }

    #[test]
    fn an_empty_match_never_splits_a_character() {
        // Node's engine moves on one UTF-16 unit, so it puts a replacement
        // between an emoji's two halves; Rust text cannot hold half an emoji.
        let args = json!({ "operation": "replace", "input": "é😀", "search": "x*", "replacement": "-", "use-regex": true });
        check_results(&[(args, json!("-é-😀-"), true)]);
    }

    #[test]
    fn split_and_join_read_lists_as_node_does() {
        let split = |input: Value, delimiter: Value| json!({ "operation": "split", "input": input, "delimiter": delimiter });
        let join = |input: Value, delimiter: Value| json!({ "operation": "join", "input": input, "join-delimiter": delimiter });
        check_results(&[
            (
                json!({ "operation": "split", "input": "a, b ,c" }),
                json!(["a", "b", "c"]),
                true,
            ),
            (split(json!(""), Value::Null), json!([]), false),
            (split(Value::Null, Value::Null), json!([]), false),
            (split(json!("a|b"), json!("|")), json!(["a", "b"]), true),
            (split(json!("a\tb"), json!("\\t")), json!(["a", "b"]), true),
            (split(json!("a,,b"), json!("")), json!(["a", "", "b"]), true),
            (split(json!("a0b"), json!(0)), json!(["a", "b"]), true),
            (split(json!([1, 2]), json!(",")), json!(["[1", "2]"]), true),
            (split(json!(12.5), json!(".")), json!(["12", "5"]), true),
            (
                json!({ "operation": "join", "input": ["a", 1, null, { "b": 2 }] }),
                json!("a, 1, , {\"b\":2}"),
                true,
            ),
            (join(json!("[1, \"x\"]"), Value::Null), json!("1, x"), true),
            (
                join(json!("['eu', 'us', ] // regions"), Value::Null),
                json!("eu, us"),
                true,
            ),
            (
                join(json!("[eu, us]"), Value::Null),
                json!("[eu, us]"),
                true,
            ),
            (join(json!("  "), Value::Null), json!(""), false),
            (join(json!(" plain "), Value::Null), json!(" plain "), true),
            (
                join(json!("{\"a\": 1}"), Value::Null),
                json!("{\"a\": 1}"),
                true,
            ),
            (join(Value::Null, Value::Null), json!(""), false),
            (join(json!(5), Value::Null), json!("5"), true),
            (join(json!(["a", "b"]), json!("\\n")), json!("a\nb"), true),
            (join(json!(["a", "b"]), json!("")), json!("a, b"), true),
            (join(json!(["a", "b"]), json!(0)), json!("a0b"), true),
            (join(json!([]), Value::Null), json!(""), false),
        ]);
    }

    #[test]
    fn case_and_trim_work_on_the_value_as_text() {
        let text = json!("  MiXed Case Éß ");
        check_results(&[
            (
                json!({ "operation": "lowercase", "input": text }),
                json!("  mixed case éß "),
                true,
            ),
            (
                json!({ "operation": "uppercase", "input": text }),
                json!("  MIXED CASE ÉSS "),
                true,
            ),
            (
                json!({ "operation": "trim", "input": text }),
                json!("MiXed Case Éß"),
                true,
            ),
            (json!({ "operation": "lowercase" }), json!(""), false),
            (
                json!({ "operation": "uppercase", "input": 5.5 }),
                json!("5.5"),
                true,
            ),
            (
                json!({ "operation": "lowercase", "input": { "A": "B" } }),
                json!("{\"a\":\"b\"}"),
                true,
            ),
            (
                json!({ "operation": "trim", "input": "   " }),
                json!(""),
                true,
            ),
        ]);
    }
}
