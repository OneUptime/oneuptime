//! The Transform Data step, as Node's `TransformData.ts` runs it: one small
//! change to one value (a default, a date format, a regular expression, a
//! replacement, a split or join, a change of case, a trim).
//!
//! Three things differ from Node, for want of what Node uses:
//!
//! - Regular expressions are Rust's syntax, run by `regex-automata`. Node
//!   runs JavaScript's syntax with its own linear-time engine. Most patterns
//!   match the same text, but the dialects differ at the edges (`\d` matches
//!   any Unicode digit here, an empty match never splits a character), and
//!   so do the reasons given for a broken pattern.
//! - Dates are read in JavaScript's date time string format and as RFC 2822
//!   (see [`parse_date_text`]); V8 also reads looser forms such as
//!   `Dec 25, 2025` and `2025/12/25`, which are not read here.
//! - Join reads a list written as JSON; Node also reads JSON5 there.

use ou_config::js_json::{self, JsObject, JsValue};
use ou_config::{TextRoom, TextTooLong};
use regex_automata::meta::Regex;
use regex_automata::Input;
use regex_syntax::hir::{Capture, Hir, HirKind};

use crate::components::{
    ComponentRunOutcome, TRANSFORM_MAX_REGEX_INPUT_LEN, TRANSFORM_MAX_REGEX_PATTERN_LEN,
};
use crate::js;
use crate::step_log::StepLog;

const MS_PER_DAY: i64 = 86_400_000;

/// What a part of a split text counts for beside its text.
const PART: usize = 96;

/// The furthest a JavaScript date reaches either side of 1970.
const MAX_TIME_MS: f64 = 8.64e15;

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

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

/// Days from 1970-01-01 to a date of the proleptic Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The date `days` after 1970-01-01: year, month and day.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// JavaScript's TimeClip: whole milliseconds, within the reach of a date.
fn time_clip(ms: f64) -> Option<i64> {
    (ms.is_finite() && ms.abs() <= MAX_TIME_MS).then(|| ms.trunc() as i64)
}

/// A number as a date: seconds when under 1e11, else milliseconds.
fn date_from_number(value: f64) -> Option<i64> {
    let ms = if value.abs() < 1e11 {
        value * 1000.0
    } else {
        value
    };
    time_clip(ms)
}

/// Reads text one byte at a time.
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    /// Takes the next byte if it is one of `options`.
    fn eat(&mut self, options: &[u8]) -> Option<u8> {
        let next = self.peek().filter(|byte| options.contains(byte))?;
        self.at += 1;
        Some(next)
    }

    /// Exactly `count` digits.
    fn digits(&mut self, count: usize) -> Option<i64> {
        let mut value = 0;
        for _ in 0..count {
            let digit = self.eat(b"0123456789")?;
            value = value * 10 + i64::from(digit - b'0');
        }
        Some(value)
    }

    /// One or more digits after a point, as milliseconds: the first three
    /// count, the rest are dropped.
    fn milliseconds(&mut self) -> Option<i64> {
        let start = self.at;
        while self.eat(b"0123456789").is_some() {}
        let digits = &self.bytes[start..self.at];
        if digits.is_empty() {
            return None;
        }
        Some(
            (0..3)
                .map(|place| digits.get(place).map_or(0, |digit| i64::from(digit - b'0')))
                .fold(0, |ms, digit| ms * 10 + digit),
        )
    }
}

/// JavaScript's date time string format: `YYYY`, `YYYY-MM` or `YYYY-MM-DD`
/// (or a signed six-digit year), then optionally `THH:mm`, `:ss` and
/// `.sss`, and an offset (`Z` or `+HH:mm`). As V8 reads it, a space or `t`
/// may stand for the `T`, `z` for `Z`, the offset may leave out its colon,
/// the seconds may have any number of digits after the point, a date-only
/// value may end in `Z`, and a day past the end of its month (up to 31)
/// counts on into the next month. A time without an offset is read as UTC:
/// Node reads it in the server's time zone, and its servers run in UTC.
fn parse_iso_date(text: &str) -> Option<i64> {
    let mut cursor = Cursor {
        bytes: text.as_bytes(),
        at: 0,
    };
    let year = match cursor.eat(b"+-") {
        Some(sign) => {
            let year = cursor.digits(6)?;
            match sign {
                b'-' if year == 0 => return None,
                b'-' => -year,
                _ => year,
            }
        }
        None => cursor.digits(4)?,
    };
    let (mut month, mut day) = (1, 1);
    if cursor.eat(b"-").is_some() {
        month = cursor.digits(2)?;
        if cursor.eat(b"-").is_some() {
            day = cursor.digits(2)?;
        }
    }
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let mut time_ms = 0;
    let mut offset_minutes = 0;
    if cursor.eat(b"Tt ").is_some() {
        let hour = cursor.digits(2)?;
        cursor.eat(b":")?;
        let minute = cursor.digits(2)?;
        let (mut second, mut ms) = (0, 0);
        if cursor.eat(b":").is_some() {
            second = cursor.digits(2)?;
            if cursor.eat(b".").is_some() {
                ms = cursor.milliseconds()?;
            }
        }
        let past_midnight = hour == 24 && (minute, second, ms) != (0, 0, 0);
        if hour > 24 || minute > 59 || second > 59 || past_midnight {
            return None;
        }
        time_ms = ((hour * 60 + minute) * 60 + second) * 1000 + ms;
        if let Some(sign) = cursor.eat(b"+-") {
            let hours = cursor.digits(2)?;
            cursor.eat(b":");
            let minutes = cursor.digits(2)?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            offset_minutes = (hours * 60 + minutes) * if sign == b'-' { -1 } else { 1 };
        }
    }
    cursor.eat(b"Zz");
    if cursor.peek().is_some() {
        return None;
    }
    let days = days_from_civil(year, month, 1) + day - 1;
    time_clip((days * MS_PER_DAY + time_ms - offset_minutes * 60_000) as f64)
}

/// Text as a date: JavaScript's date time string format
/// ([`parse_iso_date`]), or an RFC 2822 date such as
/// `Thu, 01 Jan 1970 00:00:00 GMT`.
pub(crate) fn parse_date_text(text: &str) -> Option<i64> {
    parse_iso_date(text).or_else(|| {
        let date = chrono::DateTime::parse_from_rfc2822(text).ok()?;
        time_clip(date.timestamp_millis() as f64)
    })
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

/// `parseDateInput`: milliseconds since 1970 for a number (seconds when
/// under 1e11), numeric text, or date text.
fn parse_date_input(value: &JsValue) -> Option<i64> {
    match value {
        JsValue::Number(number) => date_from_number(*number),
        JsValue::String(text) => {
            let text = js::js_trim(text);
            if is_numeric_text(text) {
                date_from_number(js::string_to_number(text))
            } else {
                parse_date_text(text)
            }
        }
        _ => None,
    }
}

/// `Date.prototype.toISOString`.
pub(crate) fn iso_string(ms: i64) -> String {
    let (year, month, day) = civil_from_days(ms.div_euclid(MS_PER_DAY));
    let in_day = ms.rem_euclid(MS_PER_DAY);
    let year = match year {
        0..=9999 => format!("{year:04}"),
        _ if year < 0 => format!("-{:06}", -year),
        _ => format!("+{year:06}"),
    };
    format!(
        "{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1000 % 60,
        in_day % 1000
    )
}

/// `Date.prototype.toUTCString`.
fn utc_string(ms: i64) -> String {
    let days = ms.div_euclid(MS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    let in_day = ms.rem_euclid(MS_PER_DAY);
    let year = if year < 0 {
        format!("-{:04}", -year)
    } else {
        format!("{year:04}")
    };
    format!(
        "{}, {day:02} {} {year} {:02}:{:02}:{:02} GMT",
        WEEKDAYS[(days + 4).rem_euclid(7) as usize],
        MONTHS[(month - 1) as usize],
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1000 % 60
    )
}

/// `formatDateValue`.
fn format_date_value(ms: i64, format: &str) -> JsValue {
    let iso = iso_string(ms);
    match format {
        "date-only" => iso[..10].into(),
        "time-only" => iso[11..19].into(),
        "utc" => utc_string(ms).into(),
        "unix-seconds" => JsValue::Number(ms.div_euclid(1000) as f64),
        "unix-ms" => JsValue::Number(ms as f64),
        _ => iso.into(),
    }
}

/// Reads a pattern. One that is none fails the step as Node's does when its engine throws: logged,
/// and on the error port. What is wrong with it is said in the shape of JavaScript's message
/// (`Invalid regular expression: /(/: ...`), the reason in the words of the regex parser here.
fn read_pattern(
    pattern: &str,
    flags: &str,
    logs: &mut StepLog,
) -> Result<Hir, ComponentRunOutcome> {
    regex_syntax::parse(pattern).map_err(|err| {
        let text = err.to_string();
        let last = text.lines().last().unwrap_or_default();
        let reason = last.strip_prefix("error: ").unwrap_or(last);
        let problem = format!("Invalid regular expression: /{pattern}/{flags}: {reason}");
        pattern_failure(problem, logs)
    })
}

/// Compiles a pattern with the one group that `group` says, as its first, and none for 0: for
/// each group a pattern has, matching it can take memory for every one of its steps.
fn compile(pattern: Hir, group: usize, logs: &mut StepLog) -> Result<Regex, ComponentRunOutcome> {
    Regex::builder()
        .build_from_hir(&with_group(pattern, group))
        // Node's engine refuses a pattern that would take too many steps; this one refuses a
        // pattern too big to build.
        .map_err(|err| pattern_failure(format!("The pattern is too large: {err}."), logs))
}

fn pattern_failure(problem: String, logs: &mut StepLog) -> ComponentRunOutcome {
    logs.push(format!("Transform Data failed: {problem}"));
    failure("", problem)
}

/// The pattern with that one of its groups as its first, and without the others.
fn with_group(pattern: Hir, group: usize) -> Hir {
    let all = |parts: Vec<Hir>| -> Vec<Hir> {
        let parts = parts.into_iter().map(|part| with_group(part, group));
        parts.collect()
    };
    match pattern.into_kind() {
        HirKind::Empty => Hir::empty(),
        HirKind::Literal(literal) => Hir::literal(literal.0),
        HirKind::Class(class) => Hir::class(class),
        HirKind::Look(look) => Hir::look(look),
        HirKind::Repetition(mut repetition) => {
            repetition.sub = Box::new(with_group(*repetition.sub, group));
            Hir::repetition(repetition)
        }
        HirKind::Capture(capture) => {
            let is_asked_for = capture.index as usize == group;
            let sub = with_group(*capture.sub, group);
            if is_asked_for {
                Hir::capture(Capture {
                    index: 1,
                    name: None,
                    sub: Box::new(sub),
                })
            } else {
                sub
            }
        }
        HirKind::Concat(parts) => Hir::concat(all(parts)),
        HirKind::Alternation(parts) => Hir::alternation(all(parts)),
    }
}

/// Replaces every match, as JavaScript's global replace finds them: after
/// a match the search goes on where it ended (so an empty match right after
/// a match counts too), and an empty match moves it on one character.
fn replace_all(
    regex: &Regex,
    text: &str,
    replacement: &str,
    room: &TextRoom,
) -> Result<String, TextTooLong> {
    let mut replaced = String::with_capacity(text.len());
    let (mut last, mut at) = (0, 0);
    while at <= text.len() {
        let Some(found) = regex.search(&Input::new(text).span(at..text.len())) else {
            break;
        };
        room.take(replacement.len())?;
        replaced.push_str(&text[last..found.start()]);
        replaced.push_str(replacement);
        last = found.end();
        at = found.end();
        if found.is_empty() {
            at += text[at..].chars().next().map_or(1, char::len_utf8);
        }
    }
    replaced.push_str(&text[last..]);
    Ok(replaced)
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
    let pattern = match read_pattern(&pattern, "", logs) {
        Ok(pattern) => pattern,
        Err(failed) => return failed,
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
        None => pattern.properties().explicit_captures_len().min(1),
    };
    let regex = match compile(pattern, group, logs) {
        Ok(regex) => regex,
        Err(failed) => return failed,
    };
    let mut captures = regex.create_captures();
    regex.captures(text.as_str(), &mut captures);
    if !captures.is_match() {
        return success("", false);
    }
    let found = captures.get_group(group.min(1));
    let result = found.map_or("", |span| &text[span.range()]);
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
    let regex = match read_pattern(&search, "g", logs).and_then(|read| compile(read, 0, logs)) {
        Ok(regex) => regex,
        Err(failed) => return Ok(failed),
    };
    if !regex.is_match(text.as_str()) {
        return Ok(success(text, false));
    }
    // The replacement is used as it is: Node hands it over through a
    // function, so `$1` is not expanded.
    let replaced = replace_all(&regex, &text, &replacement, room)?;
    Ok(success(replaced, true))
}

/// `toArrayForJoin`: a list, a list written as JSON, or one value; nothing
/// and blank text are no values.
fn to_array_for_join(value: Option<&JsValue>) -> Vec<JsValue> {
    match value {
        None | Some(JsValue::Null) => Vec::new(),
        Some(JsValue::Array(items)) => items.clone(),
        Some(JsValue::String(text)) if js::js_trim(text).is_empty() => Vec::new(),
        Some(JsValue::String(text)) => match js_json::parse(js::js_trim(text)) {
            Some(JsValue::Array(items)) => items,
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
            let Some(ms) = input.and_then(parse_date_input) else {
                let no_date = "Input Value could not be parsed as a valid date.";
                return Ok(failure("", no_date.to_string()));
            };
            let format = js::to_string_unless_null(args.get("date-format"))
                .map(|text| js::js_trim(&text).to_lowercase())
                .unwrap_or_default();
            success(format_date_value(ms, &format), true)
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

    #[test]
    fn looser_date_forms_v8_also_reads_are_not_dates_here() {
        // Node reads these with V8's legacy parser: as 2001-01-01, the year
        // 20250, 2025-01-01, 2025-01-02 and 2025-12-25.
        let looser = [
            "-000000-01-01",
            "+20250",
            "2025-1",
            "2025-01-2",
            "Dec 25, 2025",
        ];
        let failures: Vec<_> = looser
            .into_iter()
            .map(|input| {
                let args = json!({ "operation": "format-date", "input": input });
                (
                    args,
                    json!(""),
                    "Input Value could not be parsed as a valid date.",
                )
            })
            .collect();
        check_failures(&failures);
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
    fn an_extraction_takes_memory_for_one_group_of_its_pattern() -> Result<(), String> {
        let columns: Vec<String> = (0..40).map(|n| format!("é{n}")).collect();
        let line = columns.join(",") + ",";
        let pattern = "(\\w+),".repeat(40);
        let column = |group: usize| json!({ "operation": "regex-extract", "input": line, "pattern": pattern, "group": group });
        check_results(&[
            (column(1), json!("é0"), true),
            (column(17), json!("é16"), true),
            (column(40), json!("é39"), true),
            (column(41), json!(""), true),
        ]);

        let mut logs = StepLog::default();
        let compiled = read_pattern(&pattern, "", &mut logs)
            .and_then(|pattern| compile(pattern, 40, &mut logs));
        let regex = compiled.map_err(|_| format!("{:?}", logs.to_vec()))?;
        let mut cache = regex.create_cache();
        let mut captures = regex.create_captures();
        regex.search_captures_with(&mut cache, &Input::new(&line), &mut captures);
        assert!(captures.is_match());
        // All forty groups would take several times as much.
        let taken = cache.memory_usage();
        assert!(taken < 16 * 1024 * 1024, "{taken}");
        Ok(())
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
    fn a_pattern_that_does_not_compile_fails_the_step_and_is_logged() {
        let (port, values, logs) =
            transform(json!({ "operation": "regex-extract", "input": "abc", "pattern": "(" }));
        let message = "Invalid regular expression: /(/: unclosed group";
        assert_eq!(port, "error");
        assert_eq!(
            values,
            json!({ "result": "", "matched": false, "error": message })
        );
        assert_eq!(logs, [format!("Transform Data failed: {message}")]);

        let replace =
            json!({ "operation": "replace", "input": "abc", "search": "(", "use-regex": true });
        let (_, values, logs) = transform(replace);
        let message = "Invalid regular expression: /(/g: unclosed group";
        assert_eq!(
            values,
            json!({ "result": "", "matched": false, "error": message })
        );
        assert_eq!(logs, [format!("Transform Data failed: {message}")]);

        // So does one too big to build, worded by the engine.
        let huge =
            json!({ "operation": "regex-extract", "input": "abc", "pattern": "(?:\\w{100}){100}" });
        let (port, values, _) = transform(huge);
        assert_eq!(port, "error");
        assert_eq!(
            values["error"],
            json!("The pattern is too large: error building NFA.")
        );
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
