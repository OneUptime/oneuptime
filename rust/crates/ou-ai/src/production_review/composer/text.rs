//! The words and numbers a production review comment is written with (Node's
//! `ProductionReviewComposer` helpers): text from outside OneUptime made safe for a code host's
//! comment, and counts, durations, shares and ages as the comment says them.

use chrono::{DateTime, Utc};

/// GitHub's "@" never opens a mention when this follows it (`WORD_JOINER`).
pub const WORD_JOINER: &str = "\u{2060}";

/// Whether `character` is JavaScript white space (`\s`).
fn is_js_space(character: char) -> bool {
    crate::llm::is_js_white_space(character)
}

/// The first `units` UTF-16 code units of `text`, never splitting a character.
fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut taken = 0;
    for (index, character) in text.char_indices() {
        taken += character.len_utf16();
        if taken > units {
            return &text[..index];
        }
    }
    text
}

/// Text from outside OneUptime, made safe for a code host's comment before it is escaped for its
/// place (`githubSafeText`): one line, held to `max_length` characters, no "@" that could
/// mention anyone, and every web address broken - an invisible word joiner after "://" and in
/// "www." - so it shows as text and is never a link.
pub fn github_safe_text(value: Option<&str>, max_length: usize) -> String {
    let head = utf16_prefix(value.unwrap_or_default(), max_length.saturating_mul(4));
    let one_line = head
        .split(is_js_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let cut = if one_line.chars().count() > max_length {
        let kept: String = one_line
            .chars()
            .take(max_length.saturating_sub(1))
            .collect();
        format!("{kept}…")
    } else {
        one_line
    };
    cut.replace('@', &format!("@{WORD_JOINER}"))
        .replace("://", &format!(":{WORD_JOINER}//"))
        .replace("www.", &format!("www{WORD_JOINER}."))
}

/// Words OneUptime AI wrote, for a comment: as any text from outside (`githubSafeAiText`).
pub fn github_safe_ai_text(value: Option<&str>, max_length: usize) -> String {
    github_safe_text(value, max_length)
}

/// Text from outside OneUptime for a table row: no "|" splits its cell (`githubSafeCell`).
pub fn github_safe_cell(value: Option<&str>, max_length: usize) -> String {
    github_safe_text(value, max_length).replace('|', "¦")
}

/// `Math.round(value)`: half up, toward positive infinity.
fn js_round(value: f64) -> f64 {
    ou_model_hooks::js::round(value)
}

/// `value.toFixed(digits)` of a finite value: its exact decimal, rounded to `digits`, an exact
/// half away from zero (as V8 does it).
pub fn to_fixed(value: f64, digits: usize) -> String {
    let places = i32::try_from(digits).unwrap_or(2);
    let scale = 10f64.powi(places);
    // The decimal of a double is a tie only when the double is an odd number of halves of the
    // last digit kept: then Rust's formatting breaks it to even and JS away from zero.
    let halves = value.abs() * 2f64.powi(places + 1);
    let is_tie = halves.fract() == 0.0 && halves % 2.0 == 1.0;
    let text = if is_tie {
        let whole = (value.abs() * scale).floor() + 1.0;
        format!("{:.*}", digits, whole / scale)
    } else {
        format!("{:.*}", digits, value.abs())
    };
    if value < 0.0 {
        format!("-{text}")
    } else {
        text
    }
}

/// `toFixed(1).replace(/\.0$/, "")`.
fn one_decimal(value: f64) -> String {
    let fixed = to_fixed(value, 1);
    fixed
        .strip_suffix(".0")
        .map_or_else(|| fixed.clone(), str::to_string)
}

/// 1,240 - in the comment's own language, English (`formatCount`).
pub fn format_count(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let rounded = js_round(value);
    let negative = rounded < 0.0;
    let digits = format!("{:.0}", rounded.abs());
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if negative && grouped != "0" {
        format!("-{grouped}")
    } else {
        grouped
    }
}

/// "840 ms", "1.2 s", "2.5 min" (`formatDuration`).
pub fn format_duration(milliseconds: f64) -> String {
    if !milliseconds.is_finite() || milliseconds < 0.0 {
        return "0 ms".to_string();
    }
    if milliseconds < 1000.0 {
        return format!("{:.0} ms", js_round(milliseconds));
    }
    if milliseconds < 60000.0 {
        return format!("{} s", one_decimal(milliseconds / 1000.0));
    }
    format!("{} min", one_decimal(milliseconds / 60000.0))
}

/// "0.4%", "12%", "under 0.1%" (`formatPercent`).
pub fn format_percent(value: f64) -> String {
    if !value.is_finite() || value <= 0.0 {
        return "0%".to_string();
    }
    if value < 0.1 {
        return "under 0.1%".to_string();
    }
    if value < 10.0 {
        return format!("{}%", one_decimal(value));
    }
    format!("{:.0}%", js_round(value))
}

/// "5 min ago", "2 h ago", "3 days ago" before `now` (`formatAge`); nothing for a time that is
/// none.
pub fn format_age(at: Option<&str>, now: DateTime<Utc>) -> String {
    let Some(at) = at.filter(|at| !at.is_empty()) else {
        return String::new();
    };
    let Ok(time) = DateTime::parse_from_rfc3339(at) else {
        return String::new();
    };
    let minutes = (now - time.with_timezone(&Utc)).num_minutes().max(0);
    if minutes < 1 {
        return "just now".to_string();
    }
    if minutes < 60 {
        return format!("{minutes} min ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours} h ago");
    }
    let days = hours / 24;
    format!("{days} {} ago", if days == 1 { "day" } else { "days" })
}

/// An address without the slashes it ends with (`withoutTrailingSlashes`).
pub fn without_trailing_slashes(url: &str) -> &str {
    url.trim_end_matches('/')
}

/// "1 point", "3 points" (`plural`).
pub fn plural(count: u64, one: &str, many: &str) -> String {
    #[allow(clippy::cast_precision_loss)]
    let counted = format_count(count as f64);
    format!("{counted} {}", if count == 1 { one } else { many })
}

/// The letters an abbreviation is read with a vowel's sound: an NHS number, an IBAN
/// (`VOWEL_SOUNDING_LETTERS`).
const VOWEL_SOUNDING_LETTERS: &str = "AEFHILMNORSX";

/// Nouns that are not counted: "writes biometric data", with no article (`UNCOUNTED_NOUNS`).
const UNCOUNTED_NOUNS: [&str; 2] = ["data", "information"];

/// Whether a word is an abbreviation: two or more capitals or digits (`isAbbreviation`).
fn is_abbreviation(word: &str) -> bool {
    word.encode_utf16().count() >= 2
        && word
            .chars()
            .all(|character| character.is_ascii_uppercase() || character.is_ascii_digit())
}

/// A kind of data in a sentence of OneUptime's own (`withArticle`, Node's `SensitiveDataWords`):
/// "an email address", "a US Social Security number", "an IBAN", "biometric data".
pub fn with_article(name: &str) -> String {
    let trimmed = crate::code_task::present::js_trim(name);
    if trimmed.is_empty() {
        return "data".to_string();
    }
    let first_word = trimmed.split(' ').next().unwrap_or(trimmed);
    let is_first_abbreviation = is_abbreviation(first_word);
    let phrase = if is_first_abbreviation {
        trimmed.to_string()
    } else {
        let mut characters = trimmed.chars();
        match characters.next() {
            Some(first) => first.to_lowercase().chain(characters).collect(),
            None => String::new(),
        }
    };
    // Data and information are not counted: "writes biometric data".
    let last_word = phrase.rsplit(' ').next().unwrap_or(&phrase).to_lowercase();
    if UNCOUNTED_NOUNS.contains(&last_word.as_str()) {
        return phrase;
    }
    let first = phrase.chars().next().unwrap_or(' ');
    let uses_an = if is_first_abbreviation {
        VOWEL_SOUNDING_LETTERS.contains(first.to_ascii_uppercase())
    } else {
        "aeio".contains(first.to_ascii_lowercase())
    };
    format!("{} {phrase}", if uses_an { "an" } else { "a" })
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn text_from_outside_is_one_line_held_and_mentions_no_one_and_links_nowhere() {
        assert_eq!(
            github_safe_text(Some("  ping\n@octocat  at https://evil.example and www.x.y "), 200),
            format!("ping @{WORD_JOINER}octocat at https:{WORD_JOINER}//evil.example and www{WORD_JOINER}.x.y")
        );
        assert_eq!(github_safe_text(Some("abcdef"), 4), "abc…");
        assert_eq!(github_safe_text(None, 4), "");
        assert_eq!(github_safe_cell(Some("a|b"), 10), "a¦b");
    }

    #[test]
    fn numbers_are_said_as_the_comment_says_them() {
        assert_eq!(format_count(1240.4), "1,240");
        assert_eq!(format_count(999.5), "1,000");
        assert_eq!(format_count(f64::NAN), "0");
        assert_eq!(format_duration(840.4), "840 ms");
        assert_eq!(format_duration(1200.0), "1.2 s");
        assert_eq!(format_duration(1250.0), "1.3 s");
        assert_eq!(format_duration(2000.0), "2 s");
        assert_eq!(format_duration(150_000.0), "2.5 min");
        assert_eq!(format_duration(-1.0), "0 ms");
        assert_eq!(format_percent(0.0), "0%");
        assert_eq!(format_percent(0.05), "under 0.1%");
        assert_eq!(format_percent(0.44), "0.4%");
        assert_eq!(format_percent(4.0), "4%");
        assert_eq!(format_percent(12.4), "12%");
        assert_eq!(plural(1, "leak", "leaks"), "1 leak");
        assert_eq!(plural(1200, "leak", "leaks"), "1,200 leaks");
    }

    #[test]
    fn an_age_is_said_from_the_reviews_time() {
        let now = Utc
            .with_ymd_and_hms(2026, 12, 18, 10, 0, 0)
            .single()
            .unwrap_or_default();
        assert_eq!(format_age(Some("2026-12-18T09:59:30Z"), now), "just now");
        assert_eq!(format_age(Some("2026-12-18T09:55:00Z"), now), "5 min ago");
        assert_eq!(format_age(Some("2026-12-18T08:00:00Z"), now), "2 h ago");
        assert_eq!(format_age(Some("2026-12-17T09:00:00Z"), now), "1 day ago");
        assert_eq!(format_age(Some("2026-12-14T09:00:00Z"), now), "4 days ago");
        assert_eq!(format_age(Some("later"), now), "");
        assert_eq!(format_age(None, now), "");
    }

    #[test]
    fn a_kind_of_data_takes_the_article_its_sound_takes() {
        assert_eq!(with_article("Email address"), "an email address");
        assert_eq!(
            with_article("US Social Security number"),
            "a US Social Security number"
        );
        assert_eq!(with_article("IBAN"), "an IBAN");
        assert_eq!(with_article("NHS number"), "an NHS number");
        assert_eq!(with_article("Biometric data"), "biometric data");
        assert_eq!(with_article("Phone number"), "a phone number");
        assert_eq!(with_article("  "), "data");
        // "u" takes "a", as Node's rule reads it: "a user id".
        assert_eq!(with_article("User id"), "a user id");
    }

    #[test]
    fn an_address_loses_the_slashes_it_ends_with() {
        assert_eq!(
            without_trailing_slashes("https://x.example/dashboard//"),
            "https://x.example/dashboard"
        );
        assert_eq!(without_trailing_slashes("///"), "");
    }
}
