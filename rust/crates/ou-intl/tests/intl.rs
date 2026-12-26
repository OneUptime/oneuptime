//! What people see of `Intl` in their scripts: their own language, time zone and summer time, and
//! an error where something is unknown. Each expected text is what Node.js answers.

use ou_intl::{Error, Formatter, Value};
use std::cmp::Ordering;

/// 2026-07-01 and 2026-01-01, at noon in London's winter time.
const JULY: f64 = 1_782_907_200_000.0;
const JANUARY: f64 = 1_767_268_800_000.0;

fn text(text: &str) -> Value {
    Value::Text(text.to_string())
}

fn options(entries: &[(&str, &str)]) -> Value {
    Value::Object(
        entries
            .iter()
            .map(|(name, value)| ((*name).to_string(), text(value)))
            .collect(),
    )
}

/// What `new Intl.<service>(locale, options).<method>(argument)` answers, or its error's text.
fn ask(service: &str, locale: &str, given: &Value, method: &str, argument: Value) -> String {
    let answer = Formatter::new(service, &text(locale), given)
        .and_then(|formatter| formatter.call(method, &[argument]));
    match answer {
        Ok(answer) => answer.to_text(),
        Err(error) => error.to_string(),
    }
}

/// `new Date(time).toLocaleString(locale, options)`
fn date(time: f64, locale: &str, entries: &[(&str, &str)]) -> String {
    let locale = text(locale);
    let given = options(entries);
    let Some(formatter) = Formatter::for_method("Date.prototype.toLocaleString", &locale, &given)
    else {
        return "no method of dates".to_string();
    };
    match formatter.and_then(|formatter| formatter.call("format", &[Value::Number(time)])) {
        Ok(answer) => answer.to_text(),
        Err(error) => error.to_string(),
    }
}

#[test]
fn a_date_is_written_in_the_language_and_in_the_zones_summer_or_winter_time() {
    let berlin = [("timeZone", "Europe/Berlin")];
    assert_eq!(date(JULY, "de-DE", &berlin), "1.7.2026, 14:00:00");
    assert_eq!(date(JANUARY, "de-DE", &berlin), "1.1.2026, 13:00:00");

    let new_york = [("timeZone", "America/New_York"), ("timeZoneName", "short")];
    assert_eq!(date(JULY, "en-US", &new_york), "7/1/2026, 8:00:00 AM EDT");
    assert_eq!(
        date(JANUARY, "en-US", &new_york),
        "1/1/2026, 7:00:00 AM EST"
    );
}

#[test]
fn what_is_unknown_is_an_error_and_never_another_format() {
    assert_eq!(
        date(JULY, "en-US", &[("timeZone", "Mars/Base")]),
        "RangeError: Invalid time zone specified: Mars/Base"
    );
    assert_eq!(
        date(JULY, "en_US", &[]),
        "RangeError: Invalid language tag: en_US"
    );
    let money = |entries: &[(&str, &str)]| {
        let one = Value::Number(1.0);
        ask("NumberFormat", "en-US", &options(entries), "format", one)
    };
    assert_eq!(
        money(&[("style", "currency")]),
        "TypeError: Currency code is required with currency style."
    );
    assert_eq!(
        money(&[("style", "percentage")]),
        "RangeError: Value percentage out of range for Intl.NumberFormat options property style"
    );
    let too_long = format!("en-{}", ["abcdefgh"; 40].join("-"));
    let error = ask(
        "NumberFormat",
        &too_long,
        &Value::Undefined,
        "format",
        Value::Number(1.0),
    );
    assert_eq!(
        error,
        format!("RangeError: Invalid language tag: {too_long}")
    );
}

#[test]
fn numbers_are_grouped_as_the_language_does_and_long_ones_stay_exact() {
    let plain = |locale: &str, number: Value| {
        ask("NumberFormat", locale, &Value::Undefined, "format", number)
    };
    assert_eq!(
        plain("de-DE", Value::Number(1_234_567.891)),
        "1.234.567,891"
    );
    assert_eq!(
        plain("hi-IN", Value::Number(1_234_567.891)),
        "12,34,567.891"
    );
    let long = "12345678901234567890123";
    let written = "12,345,678,901,234,567,890,123";
    assert_eq!(plain("en-US", text(long)), written);
    assert_eq!(plain("en-US", Value::BigInt(long.to_string())), written);

    let dollars = options(&[("style", "currency"), ("currency", "USD")]);
    let owed = Value::Number(-1234.5);
    assert_eq!(
        ask("NumberFormat", "en-US", &dollars, "format", owed),
        "-$1,234.50"
    );
    let compact = options(&[("notation", "compact")]);
    let many = Value::Number(1_234_567.0);
    assert_eq!(
        ask("NumberFormat", "en-US", &compact, "format", many),
        "1.2M"
    );
}

#[test]
fn the_words_of_a_number_go_with_it() {
    let name = |locale: &str, currency: &str, number: f64| {
        let mut given = vec![("style", "currency"), ("currency", currency)];
        given.extend([("currencyDisplay", "name"), ("maximumFractionDigits", "0")]);
        let number = Value::Number(number);
        ask("NumberFormat", locale, &options(&given), "format", number)
    };
    assert_eq!(name("ru", "USD", 2.0), "2 доллара США");
    assert_eq!(name("ru", "USD", 5.0), "5 долларов США");
    assert_eq!(name("hi", "INR", 1.0), "1 भारतीय रुपया");

    let write = |locale: &str, given: &[(&str, &str)], number: f64| {
        let number = Value::Number(number);
        ask("NumberFormat", locale, &options(given), "format", number)
    };
    let fuel = [("style", "unit"), ("unit", "gram-per-mile")];
    assert_eq!(write("fr", &fuel, 3.0), "3\u{202f}g/mi");
    let short = [("notation", "compact")];
    assert_eq!(write("sw", &short, 837_958_094.0), "838M");
}

#[test]
fn a_range_says_its_unit_once_and_keeps_its_signs() {
    let range = |given: &[(&str, &str)], from: f64, to: f64| {
        Formatter::new("NumberFormat", &text("en"), &options(given))
            .and_then(|formatter| {
                let ends = [Value::Number(from), Value::Number(to)];
                formatter.call("formatRange", &ends)
            })
            .map_or_else(|error| error.to_string(), |answer| answer.to_text())
    };
    let dinars = [("style", "currency"), ("currency", "KWD")];
    assert_eq!(range(&dinars, 1.0, 3.0), "KWD\u{a0}1.000–3.000");
    let way = [("style", "unit"), ("unit", "kilometer")];
    assert_eq!(range(&way, 3.0, -5.0), "3–-5 km");
    assert_eq!(range(&way, -3.0, 5.0), "-3 – 5 km");
}

#[test]
fn words_are_put_in_the_order_of_the_language() -> Result<(), Error> {
    let sorted = |locale: &str| {
        let collator = Formatter::new("Collator", &text(locale), &Value::Undefined)?;
        let mut words = ["Z", "ä", "a", "z", "Ä"];
        words.sort_by(|a, b| {
            let order = collator.compare(a, b);
            order.map_or(Ordering::Equal, |order| order.total_cmp(&0.0))
        });
        Ok(words)
    };
    assert_eq!(sorted("de")?, ["a", "ä", "Ä", "z", "Z"]);
    // In Swedish it is a letter of its own after z.
    assert_eq!(sorted("sv")?, ["a", "z", "Z", "ä", "Ä"]);
    Ok(())
}

#[test]
fn lists_and_counted_words_follow_the_grammar() {
    let list = |locale: &str, items: &[&str]| {
        let items = items.iter().map(|item| text(item)).collect();
        let items = Value::List(items);
        ask("ListFormat", locale, &Value::Undefined, "format", items)
    };
    assert_eq!(list("en", &["a", "b", "c"]), "a, b, and c");
    // "y" before the sound i is "e".
    assert_eq!(list("es", &["padre", "hijo"]), "padre e hijo");
    assert_eq!(list("en", &[]), "");

    let form = |locale: &str, count: f64| {
        let count = Value::Number(count);
        ask("PluralRules", locale, &Value::Undefined, "select", count)
    };
    assert_eq!(form("ru", 1.0), "one");
    assert_eq!(form("ru", 2.0), "few");
    assert_eq!(form("ru", 5.0), "many");
}

#[test]
fn a_long_list_is_joined_without_reading_it_again_for_each_item() {
    let items = Value::List(vec![text("item"); 200_000]);
    let list = ask("ListFormat", "en", &Value::Undefined, "format", items);
    assert!(list.starts_with("item, item, "));
    assert!(list.ends_with(", and item"));
    assert_eq!(list.len(), 200_000 * "item, ".len() + "and ".len() - 2);
}

#[test]
fn a_text_is_cut_into_letters_as_people_count_them() -> Result<(), Error> {
    let segmenter = Formatter::new("Segmenter", &text("en"), &Value::Undefined)?;
    let family = "👨\u{200d}👩\u{200d}👧";
    let letters = format!("{family}e\u{301}");
    let found: Vec<(&str, usize)> = segmenter
        .segments(&letters)
        .into_iter()
        .flatten()
        .map(|segment| (segment.text, segment.index))
        .collect();
    assert_eq!(found, [(family, 0), ("e\u{301}", 8)]);
    Ok(())
}

#[test]
fn letters_change_their_case_as_in_the_language() {
    let turkish = text("tr");
    assert_eq!(ou_intl::upper_case("i", &turkish), Ok("İ".to_string()));
    assert_eq!(ou_intl::lower_case("I", &turkish), Ok("ı".to_string()));
    assert_eq!(
        ou_intl::upper_case("straße", &Value::Undefined),
        Ok("STRASSE".to_string())
    );
}

#[test]
fn accents_are_put_together_and_taken_apart() {
    let normalized = |text: &str, form: &str| {
        let mut out = String::new();
        ou_intl::normalize(text, form, &mut out).map(|is_known| (is_known, out))
    };
    assert_eq!(normalized("e\u{301}", "NFC"), Ok((true, "\u{e9}".into())));
    assert_eq!(normalized("\u{e9}", "NFD"), Ok((true, "e\u{301}".into())));
    assert_eq!(normalized("\u{fb01}", "NFKC"), Ok((true, "fi".into())));
    assert_eq!(normalized("a", "nfc"), Ok((false, String::new())));
}
