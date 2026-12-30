//! The words of OneUptime's emails, written as Node writes them in English.
//!
//! An email template's own words go through Node's server translator
//! (`Common/Server/Utils/ServerTranslation.ts`, `getServerTranslator(language,
//! { readByAPerson: true })`) by way of its helpers (`t`, `tt`, `tp`, `ttMailtoHtml`,
//! `Notification/Utils/EmailLanguage.ts`). In English the translator looks nothing up:
//! it writes the template's own words, with the spaces a number and its unit, or a number
//! and a duration word, are held together by (`Common/Types/NoBreakSpaces.ts`), a key
//! that names its meaning written as its word (`Common/Types/MeaningKeys.ts`), and its
//! `{{placeholders}}` filled (`Common/Types/Translator.ts`). This is that English path,
//! byte for byte, and what the helpers read from a value: which way it reads
//! (`Common/Types/ReadingDirection.ts`), with its markup taken out
//! (`Common/Types/HtmlMarkup.ts`).
//!
//! Node's regular expressions look behind and ahead, which the workspace's regex crate
//! does not; each is matched here by hand, as the engine matches it (leftmost, and only
//! where the engine's backtracking can find a match), with the Unicode classes it names
//! read from `regex-automata`'s tables.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use ou_i18n::{fill_placeholders, find_placeholders, placeholder_at};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use regex_automata::meta::Regex;

use crate::handlebars::{is_js_space, js_number_to_string};

// ============================================================================
// Values
// ============================================================================

/// A value a sentence's `{{placeholder}}` is filled with, as the email helpers pass it
/// (`toTemplateValues`): a number stays a number, anything else is its text.
#[derive(Debug, Clone, PartialEq)]
pub enum WordValue {
    /// Text, written as it is.
    Text(String),
    /// A number, written as JavaScript writes it (`String(value)`).
    Number(f64),
}

impl WordValue {
    /// `String(value)`.
    pub fn to_text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Number(number) => js_number_to_string(*number),
        }
    }
}

/// A sentence's values by placeholder name.
pub type WordValues = BTreeMap<String, WordValue>;

// ============================================================================
// Unicode classes
// ============================================================================

/// The Unicode classes Node's patterns name.
struct Classes {
    /// `\p{L}`.
    letter: Option<Regex>,
    /// `\p{Nd}`.
    decimal: Option<Regex>,
    /// `\p{N}`.
    number: Option<Regex>,
    /// `\p{M}`.
    mark: Option<Regex>,
    /// `[\p{Script=Latin}\p{Script=Cyrillic}\p{Script=Greek}]`.
    latin_cyrillic_greek: Option<Regex>,
    /// A letter of a script written right to left (`RIGHT_TO_LEFT_LETTER_REGEX`).
    right_to_left: Option<Regex>,
}

static CLASSES: LazyLock<Classes> = LazyLock::new(|| Classes {
    letter: Regex::new(r"\p{L}").ok(),
    decimal: Regex::new(r"\p{Nd}").ok(),
    number: Regex::new(r"\p{N}").ok(),
    mark: Regex::new(r"\p{M}").ok(),
    latin_cyrillic_greek: Regex::new(r"[\p{Script=Latin}\p{Script=Cyrillic}\p{Script=Greek}]").ok(),
    right_to_left: Regex::new(concat!(
        r"[\p{Script_Extensions=Arabic}\p{Script_Extensions=Hebrew}",
        r"\p{Script_Extensions=Syriac}\p{Script_Extensions=Thaana}",
        r"\p{Script_Extensions=Nko}\p{Script_Extensions=Adlam}",
        r"\p{Script_Extensions=Hanifi_Rohingya}\p{Script_Extensions=Mandaic}",
        r"\p{Script_Extensions=Samaritan}]"
    ))
    .ok(),
});

fn is_in(class: &Option<Regex>, c: char) -> bool {
    let mut buffer = [0u8; 4];
    let text: &str = c.encode_utf8(&mut buffer);
    class.as_ref().is_some_and(|class| class.is_match(text))
}

fn is_letter(c: char) -> bool {
    is_in(&CLASSES.letter, c)
}

fn is_decimal(c: char) -> bool {
    is_in(&CLASSES.decimal, c)
}

fn is_number(c: char) -> bool {
    is_in(&CLASSES.number, c)
}

fn is_mark(c: char) -> bool {
    is_in(&CLASSES.mark, c)
}

fn is_right_to_left_letter(c: char) -> bool {
    is_in(&CLASSES.right_to_left, c)
}

/// The character before byte `at` of `text`.
fn char_before(text: &str, at: usize) -> Option<char> {
    text.get(..at).and_then(|before| before.chars().next_back())
}

/// The character at byte `at` of `text`.
fn char_at(text: &str, at: usize) -> Option<char> {
    text.get(at..).and_then(|rest| rest.chars().next())
}

/// Where the character at byte `at` ends.
fn next_char(text: &str, at: usize) -> usize {
    at + char_at(text, at).map_or(1, char::len_utf8)
}

// ============================================================================
// Placeholders (`PLACEHOLDER`: /\{\{\s*([\w.]+)\s*\}\}/g)
// ============================================================================

/// `template` with each `{{ name }}` whose name `values` holds written as its value,
/// and every other left as it is (`fillTemplate`, for the values an email helper
/// passes).
pub fn fill_template(template: &str, values: &WordValues) -> String {
    fill_placeholders(template, |name| {
        values.get(name).map(|value| Cow::Owned(value.to_text()))
    })
}

/// Whether a template has words of its own besides its placeholders (`hasWords`).
pub fn has_words(template: &str) -> bool {
    let mut at = 0;
    for (start, _, end) in find_placeholders(template) {
        if template
            .get(at..start)
            .unwrap_or_default()
            .chars()
            .any(is_letter)
        {
            return true;
        }
        at = end;
    }
    template
        .get(at..)
        .unwrap_or_default()
        .chars()
        .any(is_letter)
}

// ============================================================================
// Meaning keys (MeaningKeys.ts)
// ============================================================================

/// The keys that name their meaning after their word: "Open (status)" is "Open"
/// (`MEANING_KEYS`).
pub const MEANING_KEYS: [&str; 49] = [
    "Bold (text formatting)",
    "Open (status)",
    "Open (invoice status)",
    "Open (pull request)",
    "Deleted (invoice status)",
    "Undefined (invoice status)",
    "Created (import result)",
    "Screen (app screen)",
    "View (database object)",
    "Table (database object)",
    "Change (schema change)",
    "Test (dbt test)",
    "Test (environment)",
    "Array (storage array)",
    "From (range start)",
    "To (range end)",
    "Expired (threat indicator)",
    "Expired (rule exception)",
    "Upcoming (rule exception)",
    "Expired (block)",
    "Not fetched yet (OAuth token)",
    "Valid (OAuth token)",
    "Not fetched yet (calendar feed)",
    "Waiting (device manager connection)",
    "Catching up (device manager connection)",
    "Failing (device manager connection)",
    "Insights (explorer analytics)",
    "Missed (target)",
    "Children (people)",
    "Recipients (of data)",
    "Write (own words)",
    "What it is (store identity)",
    "Call (phone call)",
    "Push (push notification)",
    "Read (message status)",
    "Free (storage space)",
    "Capabilities (Linux capabilities)",
    "Model (hardware model)",
    "Monthly (budget period)",
    "Quarterly (budget period)",
    "Yearly (budget period)",
    "Aggregate (disk aggregate)",
    "Aggregates (disk aggregates)",
    "Unassigned (disk not owned by a node)",
    "Up (port link)",
    "Down (port link)",
    "Georgia (US state)",
    "Override (health rule)",
    "Tag (cloud tag)",
];

/// `text` as it is written: a meaning key as its word, anything else as it is
/// (`withMeaningKeyAsItsWord`). Every key is its word, a space and its meaning in
/// brackets (`MEANING_KEY_PATTERN`).
pub fn with_meaning_key_as_its_word(text: &str) -> &str {
    if !MEANING_KEYS.contains(&text) {
        return text;
    }
    text.rfind(" (")
        .map_or(text, |at| text.get(..at).unwrap_or(text))
}

// ============================================================================
// Spaces held (NoBreakSpaces.ts)
// ============================================================================

/// The space a number and its unit, or a number and a duration word, are held by.
pub const NO_BREAK_SPACE: char = '\u{A0}';

/// A space a line may break at (`BREAKING_SPACES`).
fn is_breaking_space(c: char) -> bool {
    matches!(c, ' ' | '\u{2000}'..='\u{2006}' | '\u{2008}'..='\u{200A}' | '\u{205F}')
}

/// Where the run of breaking spaces from byte `at` ends (`at` when there is none).
fn breaking_run_end(text: &str, at: usize) -> usize {
    let rest = text.get(at..).unwrap_or_default();
    at + rest.len() - rest.trim_start_matches(is_breaking_space).len()
}

/// The units a number is held to (`ENGLISH_UNITS`), as Node orders them.
const ENGLISH_UNITS: [&str; 49] = [
    "%", "‰", "°C", "°F", "ns", "µs", "μs", "ms", "s", "sec", "secs", "m", "min", "mins", "h",
    "hr", "hrs", "d", "w", "wk", "wks", "mo", "y", "yr", "yrs", "B", "kB", "KB", "MB", "GB", "TB",
    "PB", "KiB", "MiB", "GiB", "TiB", "PiB", "bps", "Kbps", "Mbps", "Gbps", "dB", "dBm", "Hz",
    "kHz", "MHz", "GHz", "ppm", "rpm",
];

/// The duration words a number is held to (`ENGLISH_DURATION_WORDS`).
pub const ENGLISH_DURATION_WORDS: [&str; 20] = [
    "second", "seconds", "sec", "secs", "minute", "minutes", "min", "mins", "hour", "hours", "hr",
    "hrs", "day", "days", "week", "weeks", "month", "months", "year", "years",
];

/// `words` longest first, as `[...words].sort((a, b) => b.length - a.length)` orders
/// them: by length in UTF-16 units, the same lengths in their own order.
fn longest_first(words: &[&'static str]) -> Vec<&'static str> {
    let mut sorted = words.to_vec();
    sorted.sort_by_key(|word| std::cmp::Reverse(word.encode_utf16().count()));
    sorted
}

static UNITS_LONGEST_FIRST: LazyLock<Vec<&'static str>> =
    LazyLock::new(|| longest_first(&ENGLISH_UNITS));

static DURATION_WORDS_LONGEST_FIRST: LazyLock<Vec<&'static str>> =
    LazyLock::new(|| longest_first(&ENGLISH_DURATION_WORDS));

/// Whether nothing that continues a word follows byte `at` (`(?![\p{L}\p{N}_])`).
fn ends_a_word(text: &str, at: usize) -> bool {
    char_at(text, at).is_none_or(|c| !(is_letter(c) || is_number(c) || c == '_'))
}

/// Whether a duration word starts at byte `at`, and nothing that continues a word
/// follows it (`(?=(?:second|...)(?![\p{L}\p{M}\p{N}_]))`).
fn duration_word_follows(text: &str, at: usize) -> bool {
    let rest = text.get(at..).unwrap_or_default();
    ENGLISH_DURATION_WORDS.iter().any(|word| {
        rest.starts_with(word)
            && char_at(rest, word.len())
                .is_none_or(|c| !(is_letter(c) || is_mark(c) || is_number(c) || c == '_'))
    })
}

/// `text` with the spaces between a number and a duration word after it held: "5
/// minutes" does not break (`withDurationWordsHeld`).
pub fn with_duration_words_held(text: &str) -> String {
    if !text.chars().any(is_breaking_space) {
        return text.to_string();
    }
    let mut held = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(c) = char_at(text, at) {
        if is_breaking_space(c) && char_before(text, at).is_some_and(is_decimal) {
            let end = breaking_run_end(text, at);
            if duration_word_follows(text, end) {
                held.push(NO_BREAK_SPACE);
            } else {
                held.push_str(text.get(at..end).unwrap_or_default());
            }
            at = end;
            continue;
        }
        held.push(c);
        at += c.len_utf8();
    }
    held
}

/// Where the unit, or the duration word, after a number that ends at byte `at` ends:
/// `[ ]?(?:UNITS)`, or `[ ](?:DURATIONS)` when duration words count, then nothing that
/// continues a word.
fn unit_after(text: &str, at: usize, duration_words: bool) -> Option<usize> {
    let rest = text.get(at..).unwrap_or_default();
    let spaced = rest.starts_with(' ');
    let unit_starts = [spaced.then_some(at + 1), Some(at)];
    for start in unit_starts.into_iter().flatten() {
        let from = text.get(start..).unwrap_or_default();
        for unit in UNITS_LONGEST_FIRST.iter() {
            if from.starts_with(unit) && ends_a_word(text, start + unit.len()) {
                return Some(start + unit.len());
            }
        }
    }
    if duration_words && spaced {
        let from = text.get(at + 1..).unwrap_or_default();
        for word in DURATION_WORDS_LONGEST_FIRST.iter() {
            if from.starts_with(word) && ends_a_word(text, at + 1 + word.len()) {
                return Some(at + 1 + word.len());
            }
        }
    }
    None
}

/// Where the run of digits from byte `at` ends, with each separator in `separators`
/// that a digit follows (`\p{Nd}+(?:[.,]\p{Nd}+)*`).
fn digits_end(text: &str, at: usize, separators: &[char]) -> usize {
    let mut end = at;
    loop {
        while let Some(c) = char_at(text, end).filter(|c| is_decimal(*c)) {
            end += c.len_utf8();
        }
        match char_at(text, end) {
            Some(separator)
                if separators.contains(&separator)
                    && char_at(text, end + separator.len_utf8()).is_some_and(is_decimal) =>
            {
                end += separator.len_utf8();
            }
            _ => return end,
        }
    }
}

/// The zero of each run of digits `toDigits` reads.
const DIGIT_ZEROS: [u32; 6] = [0x30, 0x660, 0x6F0, 0x966, 0x9E6, 0xFF10];

/// A number's digits, as the ASCII digits they are (`toDigits`): "۱۲" is "12".
fn to_digits(number: &str) -> String {
    number
        .chars()
        .filter_map(|c| {
            let code = u32::from(c);
            DIGIT_ZEROS
                .iter()
                .find(|zero| (**zero..=**zero + 9).contains(&code))
                .and_then(|zero| char::from_digit(code - zero, 10))
        })
        .collect()
}

/// The numbers a template's English holds to a unit: its placeholders, and its digits.
#[derive(Debug, Default)]
struct NumbersWithUnits {
    placeholders: BTreeSet<String>,
    digits: BTreeSet<String>,
}

/// The placeholders and numbers `english` writes before a unit or a duration word
/// (`findNumbersWithUnits`), or nothing.
fn find_numbers_with_units(english: &str, duration_words: bool) -> Option<NumbersWithUnits> {
    if !english.contains("}}") && !english.chars().any(is_decimal) {
        return None;
    }
    let mut numbers = NumbersWithUnits::default();
    let mut at = 0;
    while let Some(c) = char_at(english, at) {
        let number = match placeholder_at(english, at) {
            Some((name, end)) => Some((Err(name), end)),
            None if is_decimal(c)
                && !char_before(english, at).is_some_and(|b| {
                    is_letter(b) || is_number(b) || matches!(b, '_' | '.' | ',')
                }) =>
            {
                let end = digits_end(english, at, &['.', ',']);
                Some((Ok(english.get(at..end).unwrap_or_default()), end))
            }
            None => None,
        };
        let held = number.and_then(|(number, end)| {
            unit_after(english, end, duration_words).map(|unit_end| (number, unit_end))
        });
        match held {
            Some((number, end)) => {
                match number {
                    Err(name) => numbers.placeholders.insert(name.to_string()),
                    Ok(digits) => numbers.digits.insert(to_digits(digits)),
                };
                at = end;
            }
            None => at += c.len_utf8(),
        }
    }
    (!numbers.placeholders.is_empty() || !numbers.digits.is_empty()).then_some(numbers)
}

/// Where a run of spaces was found to hold: the match, what it reads before the
/// spaces, and the spaces.
struct SpacesFound<'t> {
    end: usize,
    read: &'t str,
    spaces: (usize, usize),
}

/// What is written as it is in a text (`AS_WRITTEN_IN_TEXT`: /`[^`]*`|<\/?[A-Za-z][^<>]*>/g):
/// code between backticks, and a tag.
fn as_written_in_text(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut at = 0;
    while let Some(c) = char_at(text, at) {
        let end = match c {
            '`' => text
                .get(at + 1..)
                .and_then(|rest| rest.find('`'))
                .map(|close| at + 1 + close + 1),
            '<' => {
                let rest = text.get(at + 1..).unwrap_or_default();
                let name = rest.strip_prefix('/').unwrap_or(rest);
                name.starts_with(|c: char| c.is_ascii_alphabetic())
                    .then(|| name.find(['<', '>']))
                    .flatten()
                    .filter(|stop| name.get(*stop..).is_some_and(|s| s.starts_with('>')))
                    .map(|stop| text.len() - name.len() + stop + 1)
            }
            _ => None,
        };
        match end {
            Some(end) => {
                ranges.push((at, end));
                at = end;
            }
            None => at += c.len_utf8(),
        }
    }
    ranges
}

/// `text` with each run of spaces `find` finds, and `holds` keeps, made one no-break
/// space - unless it starts inside what is written as it is (`replaceSpaces`).
fn replace_spaces<'t>(
    text: &'t str,
    find: impl Fn(&'t str, usize) -> Option<SpacesFound<'t>>,
    holds: impl Fn(&str) -> bool,
) -> String {
    let mut ranges: Option<Vec<(usize, usize)>> = None;
    let mut result = String::new();
    let mut written = 0;
    let mut at = 0;
    while let Some(c) = char_at(text, at) {
        let Some(found) = find(text, at) else {
            at += c.len_utf8();
            continue;
        };
        at = found.end;
        let (spaces_start, spaces_end) = found.spaces;
        let ranges = ranges.get_or_insert_with(|| as_written_in_text(text));
        let inside = ranges
            .binary_search_by(|(start, end)| {
                if spaces_start < *start {
                    std::cmp::Ordering::Greater
                } else if spaces_start >= *end {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok();
        if inside || !holds(found.read) {
            continue;
        }
        result.push_str(text.get(written..spaces_start).unwrap_or_default());
        result.push(NO_BREAK_SPACE);
        written = spaces_end;
    }
    if written == 0 {
        return text.to_string();
    }
    result.push_str(text.get(written..).unwrap_or_default());
    result
}

/// `{{name}}` and the spaces after it, before more words (`PLACEHOLDER_BEFORE_SPACES`).
fn placeholder_before_spaces(text: &str, at: usize) -> Option<SpacesFound<'_>> {
    let (name, end) = placeholder_at(text, at)?;
    let spaces_end = breaking_run_end(text, end);
    (spaces_end > end && char_at(text, spaces_end).is_some_and(|c| !is_js_space(c))).then_some(
        SpacesFound {
            end: spaces_end,
            read: name,
            spaces: (end, spaces_end),
        },
    )
}

/// `{{name}}.` and the spaces after it, before a letter: "the {{count}}. time"
/// (`ORDINAL_PLACEHOLDER_BEFORE_SPACES`).
fn ordinal_placeholder_before_spaces(text: &str, at: usize) -> Option<SpacesFound<'_>> {
    let (name, end) = placeholder_at(text, at)?;
    let dot_end = end + text.get(end..)?.strip_prefix('.').map(|_| 1)?;
    let spaces_end = breaking_run_end(text, dot_end);
    (spaces_end > dot_end && char_at(text, spaces_end).is_some_and(is_letter)).then_some(
        SpacesFound {
            end: spaces_end,
            read: name,
            spaces: (dot_end, spaces_end),
        },
    )
}

/// A number and the spaces after it, before more words (`DIGITS_BEFORE_SPACES`).
fn digits_before_spaces(text: &str, at: usize) -> Option<SpacesFound<'_>> {
    let first = char_at(text, at).filter(|c| is_decimal(*c))?;
    let joined = char_before(text, at).is_some_and(|b| {
        is_in(&CLASSES.latin_cyrillic_greek, b)
            || is_number(b)
            || matches!(b, '_' | '.' | ',' | '\u{66B}')
    });
    if joined {
        return None;
    }
    let end = digits_end(text, at + first.len_utf8(), &['.', ',', '\u{66B}']);
    let spaces_end = breaking_run_end(text, end);
    (spaces_end > end && char_at(text, spaces_end).is_some_and(|c| !is_js_space(c))).then(|| {
        SpacesFound {
            end: spaces_end,
            read: text.get(at..end).unwrap_or_default(),
            spaces: (end, spaces_end),
        }
    })
}

/// Arabic's units of two words, whose space is held too (`UNITS_OF_TWO_WORDS`).
const UNITS_OF_TWO_WORDS: [(&str, &str); 5] = [
    ("ملي", "ث"),
    ("ملي", "ثانية"),
    ("مللي", "ثانية"),
    ("ميلي", "ثانية"),
    ("نانو", "ثانية"),
];

/// The spaces inside a unit of two words held to its number (`SPACES_INSIDE_A_HELD_UNIT`).
fn spaces_inside_a_held_unit(text: &str, at: usize) -> Option<SpacesFound<'_>> {
    let end = breaking_run_end(text, at);
    if end == at {
        return None;
    }
    let before = text.get(..at)?;
    let after = text.get(end..)?;
    UNITS_OF_TWO_WORDS
        .iter()
        .any(|(first, second)| {
            before
                .strip_suffix(first)
                .and_then(|b| b.strip_suffix(NO_BREAK_SPACE))
                .is_some_and(|b| b.ends_with("}}") || b.chars().next_back().is_some_and(is_decimal))
                && after.strip_prefix(second).is_some_and(|rest| {
                    rest.chars()
                        .next()
                        .is_none_or(|c| !(is_letter(c) || is_mark(c) || is_number(c)))
                })
        })
        .then_some(SpacesFound {
            end,
            read: "",
            spaces: (at, end),
        })
}

/// `words` with the space inside an Arabic unit of two words held
/// (`withUnitsOfTwoWordsHeld`).
fn with_units_of_two_words_held(words: String) -> String {
    let has_one = UNITS_OF_TWO_WORDS.iter().any(|(first, _)| {
        words.match_indices(NO_BREAK_SPACE).any(|(at, _)| {
            let after = at + NO_BREAK_SPACE.len_utf8();
            words.get(after..).is_some_and(|rest| {
                rest.strip_prefix(first)
                    .is_some_and(|rest| rest.starts_with(is_breaking_space))
            })
        })
    });
    if !has_one {
        return words;
    }
    replace_spaces(&words, spaces_inside_a_held_unit, |_| true)
}

/// `words` with each space after a number its English holds to a unit, or to a
/// duration word, held (`withNumbersKeptWithUnits`).
pub fn with_numbers_kept_with_units(words: &str, english: &str, duration_words: bool) -> String {
    if !words.chars().any(is_breaking_space) {
        return words.to_string();
    }
    let Some(numbers) = find_numbers_with_units(english, duration_words) else {
        return words.to_string();
    };
    let mut result = words.to_string();
    if !numbers.placeholders.is_empty() {
        result = replace_spaces(&result, placeholder_before_spaces, |name| {
            numbers.placeholders.contains(name)
        });
        if duration_words {
            result = replace_spaces(&result, ordinal_placeholder_before_spaces, |name| {
                numbers.placeholders.contains(name)
            });
        }
    }
    if !numbers.digits.is_empty() {
        result = replace_spaces(&result, digits_before_spaces, |digits| {
            numbers.digits.contains(&to_digits(digits))
        });
    }
    with_units_of_two_words_held(result)
}

// ============================================================================
// English (Translator.ts, getServerTranslator("en", { readByAPerson: true }))
// ============================================================================

/// A fixed text in English (`translateText`): a meaning key as its word, and a number's
/// duration word held to it.
pub fn translate_text(text: &str) -> String {
    with_duration_words_held(with_meaning_key_as_its_word(text))
}

/// A sentence with `{{placeholders}}`, in English (`translateTemplate`): its own words
/// with each number held to its unit, then filled.
pub fn translate_template(template: &str, values: &WordValues) -> String {
    if has_words(template) {
        fill_template(
            &with_numbers_kept_with_units(template, template, true),
            values,
        )
    } else {
        fill_template(template, values)
    }
}

/// The sentence for `count`, in English (`translatePlural`): `one` for exactly one,
/// `other` for any other count, with `{{count}}` written as English writes numbers
/// unless the values name their own.
pub fn translate_plural(one: &str, other: &str, count: f64, values: &WordValues) -> String {
    let english = if count == 1.0 { one } else { other };
    let mut all = WordValues::new();
    all.insert("count".to_string(), WordValue::Text(format_number(count)));
    all.extend(
        values
            .iter()
            .map(|(name, value)| (name.clone(), value.clone())),
    );
    translate_template(english, &all)
}

/// What a filled sentence holds where its slot was (`SLOT_MARKER`).
const SLOT_MARKER: char = '\0';

/// A value that is a slot's marker (`isSlotMarker`): the marker, or a numbered one.
fn is_slot_marker(value: &str) -> bool {
    if value == "\0" {
        return true;
    }
    value
        .strip_prefix('\u{E000}')
        .and_then(|rest| rest.strip_suffix('\u{E000}'))
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

/// The English sentence of `template` with its values set apart where they read the
/// other way (`fillSettingValuesApart` in a left-to-right sentence).
fn fill_setting_values_apart(template: &str, values: &WordValues) -> String {
    let mut filled = String::with_capacity(template.len());
    let mut at = 0;
    for (start, name, end) in find_placeholders(template) {
        if let Some(value) = values.get(name) {
            filled.push_str(template.get(at..start).unwrap_or_default());
            let text = value.to_text();
            if is_slot_marker(&text) {
                filled.push_str(&text);
            } else {
                filled.push_str(&set_apart_in_sentence(&text));
            }
            at = end;
        }
    }
    filled.push_str(template.get(at..).unwrap_or_default());
    filled
}

/// The words of an English sentence before and after its `slot` (`getTemplateAround`):
/// the sentence filled with its other values, set apart where they read right to left,
/// and parted where the slot is. A sentence that holds the slot other than once is
/// filled plainly, and all of it is before.
pub fn template_around(template: &str, slot: &str, values: &WordValues) -> (String, String) {
    let mut with_marker = values.clone();
    with_marker.insert(slot.to_string(), WordValue::Text(SLOT_MARKER.to_string()));
    let split = |sentence: String| -> Option<(String, String)> {
        let mut parts = sentence.split(SLOT_MARKER);
        let before = parts.next()?.to_string();
        let after = parts.next()?.to_string();
        parts.next().is_none().then_some((before, after))
    };
    let translated = if has_words(template) {
        fill_setting_values_apart(
            &with_numbers_kept_with_units(template, template, true),
            &with_marker,
        )
    } else {
        fill_setting_values_apart(template, &with_marker)
    };
    split(translated)
        .or_else(|| split(fill_template(template, &with_marker)))
        .unwrap_or_else(|| (fill_template(template, values), String::new()))
}

/// A number as English writes it (`value.toLocaleString("en-u-nu-latn")`): its
/// shortest digits that read back as it, at most three after the point (half away from
/// zero, with no zeros after the fraction's last digit), the thousands set apart with
/// commas. Other languages write numbers their own ways, which the server's locales do
/// not yet say.
pub fn format_number(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    if value.is_infinite() {
        return format!("{sign}∞");
    }
    // Its digits, and where the point falls in them.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let mut digits: Vec<u8> = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    let mut point = exponent.parse::<i64>().unwrap_or(0) + 1;
    while point <= 0 {
        digits.insert(0, 0);
        point += 1;
    }
    let mut point = usize::try_from(point).unwrap_or(0);
    while digits.len() < point {
        digits.push(0);
    }
    if digits.len() > point + 3 {
        let round_up = digits.get(point + 3).is_some_and(|d| *d >= 5);
        digits.truncate(point + 3);
        let mut carry = round_up;
        for digit in digits.iter_mut().rev() {
            if !carry {
                break;
            }
            *digit += 1;
            carry = *digit == 10;
            if carry {
                *digit = 0;
            }
        }
        if carry {
            digits.insert(0, 1);
            point += 1;
        }
    }
    let fraction = digits.split_off(point);
    let kept = fraction
        .iter()
        .rposition(|d| *d != 0)
        .map_or(0, |last| last + 1);
    let mut written = sign.to_string();
    for (index, digit) in digits.iter().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            written.push(',');
        }
        written.push(char::from(b'0' + digit));
    }
    if kept > 0 {
        written.push('.');
        written.extend(fraction.iter().take(kept).map(|d| char::from(b'0' + d)));
    }
    written
}

// ============================================================================
// Which way a text reads (ReadingDirection.ts)
// ============================================================================

/// How much of a text is read for which way it reads, in UTF-16 units
/// (`TEXT_DIRECTION_SCAN_LENGTH`).
const TEXT_DIRECTION_SCAN_LENGTH: usize = 4096;

/// The way a text reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadingDirection {
    /// `ltr`.
    LeftToRight,
    /// `rtl`.
    RightToLeft,
}

impl ReadingDirection {
    /// `ltr` or `rtl`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LeftToRight => "ltr",
            Self::RightToLeft => "rtl",
        }
    }
}

/// The first characters of `text`, as many as `text.slice(0, 4096)` keeps whole.
fn scanned_part(text: &str) -> &str {
    let mut units = 0;
    for (at, c) in text.char_indices() {
        units += c.len_utf16();
        if units > TEXT_DIRECTION_SCAN_LENGTH {
            return text.get(..at).unwrap_or(text);
        }
    }
    text
}

/// The first strong isolate a set-apart value opens with.
const FIRST_STRONG_ISOLATE: char = '\u{2068}';
/// The isolate a set-apart value closes with.
const POP_DIRECTIONAL_ISOLATE: char = '\u{2069}';

/// `value` as a left-to-right sentence holds it: between isolates when one of its
/// letters reads right to left (`setApartInSentence`).
pub fn set_apart_in_sentence(value: &str) -> String {
    let set_apart = scanned_part(value)
        .chars()
        .any(|c| is_letter(c) && is_right_to_left_letter(c));
    if set_apart {
        format!("{FIRST_STRONG_ISOLATE}{value}{POP_DIRECTIONAL_ISOLATE}")
    } else {
        value.to_string()
    }
}

/// `text` with each web address between isolates, so its letters count as the
/// address's own (`WEB_ADDRESS_REGEX`).
fn with_web_addresses_isolated(text: &str) -> String {
    let mut isolated = String::with_capacity(text.len());
    let mut at = 0;
    let mut written = 0;
    while let Some(c) = char_at(text, at) {
        let joined = char_before(text, at)
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, '+' | '.' | '-'));
        let scheme_end = if c.is_ascii_alphabetic() && !joined {
            let rest = text.get(at + 1..).unwrap_or_default();
            let len = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')))
                .unwrap_or(rest.len());
            (len <= 31 && rest.get(len..).is_some_and(|r| r.starts_with("://")))
                .then_some(at + 1 + len + 3)
        } else {
            None
        };
        match scheme_end {
            Some(scheme_end) => {
                let rest = text.get(scheme_end..).unwrap_or_default();
                let end = scheme_end
                    + rest
                        .find(|c: char| is_js_space(c) || ('\u{2066}'..='\u{2069}').contains(&c))
                        .unwrap_or(rest.len());
                isolated.push_str(text.get(written..at).unwrap_or_default());
                isolated.push(FIRST_STRONG_ISOLATE);
                isolated.push_str(text.get(at..end).unwrap_or_default());
                isolated.push(POP_DIRECTIONAL_ISOLATE);
                written = end;
                at = end;
            }
            None => at += c.len_utf8(),
        }
    }
    isolated.push_str(text.get(written..).unwrap_or_default());
    isolated
}

/// Letters counted one way or the other, and the way the first read.
#[derive(Debug, Default)]
struct LetterCount {
    right_to_left: usize,
    left_to_right: usize,
    first: Option<ReadingDirection>,
}

impl LetterCount {
    fn count(&mut self, direction: ReadingDirection) {
        match direction {
            ReadingDirection::RightToLeft => self.right_to_left += 1,
            ReadingDirection::LeftToRight => self.left_to_right += 1,
        }
        self.first = self.first.or(Some(direction));
    }

    fn direction(&self) -> Option<ReadingDirection> {
        match self.right_to_left.cmp(&self.left_to_right) {
            std::cmp::Ordering::Equal => self.first,
            std::cmp::Ordering::Greater => Some(ReadingDirection::RightToLeft),
            std::cmp::Ordering::Less => Some(ReadingDirection::LeftToRight),
        }
    }
}

/// Which way most of a text's letters read, outside what it sets apart, else inside
/// it, else none (`getTextReadingDirectionByMostLetters`).
pub fn text_reading_direction_by_most_letters(text: &str) -> Option<ReadingDirection> {
    if text.is_empty() {
        return None;
    }
    let mut outside = LetterCount::default();
    let mut inside = LetterCount::default();
    let mut depth = 0usize;
    for c in with_web_addresses_isolated(scanned_part(text)).chars() {
        if ('\u{2066}'..='\u{2068}').contains(&c) {
            depth += 1;
            continue;
        }
        if c == POP_DIRECTIONAL_ISOLATE {
            depth = depth.saturating_sub(1);
            continue;
        }
        if !is_letter(c) {
            continue;
        }
        let direction = if is_right_to_left_letter(c) {
            ReadingDirection::RightToLeft
        } else {
            ReadingDirection::LeftToRight
        };
        if depth > 0 {
            inside.count(direction);
        } else {
            outside.count(direction);
        }
    }
    outside.direction().or_else(|| inside.direction())
}

// ============================================================================
// Markup taken out (HtmlMarkup.ts)
// ============================================================================

/// Whitespace to an HTML tag's reading (`isWhitespace`).
fn is_markup_space(c: char) -> bool {
    if c.is_ascii() {
        matches!(c, '\t'..='\r' | ' ')
    } else {
        is_js_space(c)
    }
}

/// Where the tag whose body starts at byte `body` ends: after its first `>` outside a
/// quoted attribute value (`scanTagEnd`).
fn scan_tag_end(html: &str, body: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut value_next = false;
    for (offset, c) in html.get(body..)?.char_indices() {
        if let Some(open) = quote {
            if c == open {
                quote = None;
            }
            continue;
        }
        if c == '>' {
            return Some(body + offset + 1);
        }
        if value_next && (c == '"' || c == '\'') {
            quote = Some(c);
            value_next = false;
            continue;
        }
        if c == '=' {
            value_next = true;
        } else if !is_markup_space(c) {
            value_next = false;
        }
    }
    None
}

/// Where a tag whose body starts at each byte from `from` ends, worked out once from
/// the end of the text (`findTagEnds`): what [`scan_tag_end`] finds, in time that grows
/// with the text alone.
fn find_tag_ends(html: &str, from: usize) -> Vec<Option<usize>> {
    let size = html.len().saturating_sub(from);
    let mut tag_ends: Vec<Option<usize>> = vec![None; size + 1];
    let mut value_ends: Vec<Option<usize>> = vec![None; size + 1];
    let mut next_double_quote: Option<usize> = None;
    let mut next_single_quote: Option<usize> = None;
    let mut next = size;
    for (offset, c) in html.get(from..).unwrap_or_default().char_indices().rev() {
        let position = from + offset;
        let following_tag = tag_ends.get(next).copied().flatten();
        let following_value = value_ends.get(next).copied().flatten();
        let (tag, value) = match c {
            '>' => (Some(position + 1), Some(position + 1)),
            '=' => (following_value, following_value),
            '"' | '\'' => {
                let close = if c == '"' {
                    next_double_quote
                } else {
                    next_single_quote
                };
                let value =
                    close.and_then(|close| tag_ends.get(close - from + 1).copied().flatten());
                (following_tag, value)
            }
            _ if is_markup_space(c) => (following_tag, following_value),
            _ => (following_tag, following_tag),
        };
        tag_ends[offset] = tag;
        value_ends[offset] = value;
        if c == '"' {
            next_double_quote = Some(position);
        } else if c == '\'' {
            next_single_quote = Some(position);
        }
        next = offset;
    }
    tag_ends
}

/// `html` with each tag and comment replaced by what `replace` makes of it, and each
/// `<` that opens nothing that ends dropped (`replaceHtmlMarkup`, read neither with
/// `lessThanAsText` nor `rawTextElements`).
pub fn replace_html_markup(html: &str, replace: impl FnMut(&str) -> String) -> String {
    replace_html_markup_as(html, replace, HtmlMarkupReading::default())
}

/// How [`replace_html_markup_as`] reads a text (`HtmlMarkupReading`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HtmlMarkupReading {
    /// A `<` that starts nothing - one not followed by a letter, `/`, `!` or `?`, as
    /// "x < 3600" or "<= 5" - is text, as a browser reads it, and stays.
    pub less_than_as_text: bool,
    /// A script, style, iframe, noembed or noframes element goes whole, what it holds
    /// included; the text of a title, textarea or xmp element is read as text.
    pub raw_text_elements: bool,
}

/// The elements whose content is no markup (`NAMED_ELEMENTS`): the hidden ones first,
/// which go whole.
const NAMED_ELEMENTS: [(&str, bool); 8] = [
    ("script", true),
    ("style", true),
    ("iframe", true),
    ("noembed", true),
    ("noframes", true),
    ("title", false),
    ("textarea", false),
    ("xmp", false),
];

/// Whether the byte after a `<` starts markup (`startsMarkup`): a letter, `/`, `!` or
/// `?`.
fn starts_markup(byte: Option<u8>) -> bool {
    byte.is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'/' | b'!' | b'?'))
}

/// Whether a byte ends a tag's name (`TAG_NAME_END`).
fn ends_tag_name(byte: Option<u8>) -> bool {
    matches!(
        byte,
        Some(b'\t' | b'\n' | 0x0c | b'\r' | b' ' | b'/' | b'>')
    )
}

/// Which of [`NAMED_ELEMENTS`] the tag opened at `open` is (`namedElementOf`).
fn named_element_of(html: &str, open: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    NAMED_ELEMENTS.iter().position(|(name, _)| {
        let named = name
            .bytes()
            .enumerate()
            .all(|(at, c)| bytes.get(open + 1 + at).map(|b| b | 0x20) == Some(c));
        named && ends_tag_name(bytes.get(open + 1 + name.len()).copied())
    })
}

/// Where the first end tag of `name` at or after `from` starts, in any case
/// (`endTagOf`).
fn end_tag_of(html: &str, name: &str, from: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut at = from;
    while let Some(found) = html.get(at..).and_then(|rest| rest.find("</")) {
        let start = at + found;
        let named = name
            .bytes()
            .enumerate()
            .all(|(offset, c)| bytes.get(start + 2 + offset).map(|b| b | 0x20) == Some(c));
        if named && ends_tag_name(bytes.get(start + 2 + name.len()).copied()) {
            return Some(start);
        }
        at = start + 2;
    }
    None
}

/// `html` with each tag and comment replaced by what `replace` makes of it, and each
/// `<` that opens nothing that ends dropped, read as `reading` says
/// (`replaceHtmlMarkup`).
pub fn replace_html_markup_as(
    html: &str,
    mut replace: impl FnMut(&str) -> String,
    reading: HtmlMarkupReading,
) -> String {
    walk_html_markup(html, &mut replace, reading)
}

fn walk_html_markup(
    html: &str,
    replace: &mut dyn FnMut(&str) -> String,
    reading: HtmlMarkupReading,
) -> String {
    let Some(first_open) = html.find('<') else {
        return html.to_string();
    };
    let last_greater_than = html.rfind('>');
    if !reading.less_than_as_text && last_greater_than.is_none_or(|last| last < first_open) {
        return html.replace('<', "");
    }
    let bytes = html.as_bytes();
    let mut tag_ends: Option<(Vec<Option<usize>>, usize)> = None;
    let mut comment_close: Option<Option<usize>> = None;
    let mut less_than_run_end: Option<usize> = None;
    let mut no_end_tag = [false; NAMED_ELEMENTS.len()];
    let mut text = html.get(..first_open).unwrap_or_default().to_string();
    let mut index = first_open;
    while index < html.len() {
        let Some(open) = html
            .get(index..)
            .and_then(|rest| rest.find('<'))
            .map(|o| index + o)
        else {
            text.push_str(html.get(index..).unwrap_or_default());
            return text;
        };
        text.push_str(html.get(index..open).unwrap_or_default());
        if reading.less_than_as_text {
            let run_end = match less_than_run_end {
                Some(run_end) if open < run_end => run_end,
                _ => {
                    let mut run_end = open + 1;
                    while bytes.get(run_end) == Some(&b'<') {
                        run_end += 1;
                    }
                    less_than_run_end = Some(run_end);
                    run_end
                }
            };
            if !starts_markup(bytes.get(run_end).copied()) {
                text.push_str(html.get(open..run_end).unwrap_or_default());
                index = run_end;
                continue;
            }
            if open + 1 < run_end {
                index = run_end - 1;
                continue;
            }
        }
        let mut end = if last_greater_than.is_none_or(|last| open > last) {
            None
        } else if html
            .get(open..)
            .is_some_and(|rest| rest.starts_with("<!--"))
        {
            let search_from = open + 2;
            let stale = match comment_close {
                None => true,
                Some(Some(close)) => close < search_from,
                Some(None) => false,
            };
            if stale {
                comment_close = Some(
                    html.get(search_from..)
                        .and_then(|rest| rest.find("-->"))
                        .map(|at| search_from + at),
                );
            }
            comment_close.flatten().map(|close| close + 3)
        } else if let Some((ends, from)) = &tag_ends {
            ends.get(open + 1 - from).copied().flatten()
        } else {
            let end = scan_tag_end(html, open + 1);
            if end.is_none() {
                tag_ends = Some((find_tag_ends(html, open + 1), open + 1));
            }
            end
        };
        let element = match end {
            Some(_) if reading.raw_text_elements => named_element_of(html, open),
            _ => None,
        };
        if let (Some(element), Some(tag_end)) = (element, end) {
            let (name, hidden) = NAMED_ELEMENTS[element];
            let end_tag_at = match no_end_tag[element] {
                true => None,
                false => end_tag_of(html, name, tag_end),
            };
            let element_end = match end_tag_at {
                Some(at) if hidden => html
                    .get(at + 2 + name.len()..)
                    .and_then(|rest| rest.find('>'))
                    .map(|found| at + 2 + name.len() + found),
                _ => None,
            };
            match (end_tag_at, element_end) {
                // A hidden element goes whole, what it holds included.
                (Some(_), Some(element_end)) => end = Some(element_end + 1),
                // Another's text is read as text, its markup taken out.
                (Some(end_tag_at), None) if !hidden => {
                    let mut text_end = end_tag_at;
                    while text_end > tag_end && bytes.get(text_end - 1) == Some(&b'<') {
                        text_end -= 1;
                    }
                    text.push_str(&replace(html.get(open..tag_end).unwrap_or_default()));
                    let inner = HtmlMarkupReading {
                        less_than_as_text: reading.less_than_as_text,
                        raw_text_elements: false,
                    };
                    text.push_str(&walk_html_markup(
                        html.get(tag_end..text_end).unwrap_or_default(),
                        replace,
                        inner,
                    ));
                    index = end_tag_at;
                    continue;
                }
                // No end tag: none is looked for again, and the tag alone is markup.
                _ => no_end_tag[element] = true,
            }
        }
        match end {
            Some(end) => {
                text.push_str(&replace(html.get(open..end).unwrap_or_default()));
                index = end;
            }
            None => index = open + 1,
        }
    }
    text
}

/// `html` with every tag and comment taken out (`removeHtmlMarkup`).
pub fn remove_html_markup(html: &str) -> String {
    replace_html_markup(html, |_| String::new())
}

// ============================================================================
// The email helpers' readings of a value (EmailLanguage.ts)
// ============================================================================

/// The longest character reference counted as one (`MAX_REFERENCE_LENGTH`).
const MAX_REFERENCE_LENGTH: usize = 10;

/// `text` without its character references: "&#x200F;", "&quot;"
/// (`withoutCharacterReferences`).
fn without_character_references(text: &str) -> String {
    let mut written = String::with_capacity(text.len());
    let mut index = 0;
    while let Some(c) = char_at(text, index) {
        if c == '&' {
            let mut end = index + 1;
            while char_at(text, end).is_some_and(|c| c == '#' || c.is_ascii_alphanumeric())
                && end - index <= MAX_REFERENCE_LENGTH
            {
                end += 1;
            }
            if end > index + 1 && char_at(text, end) == Some(';') {
                index = end + 1;
                continue;
            }
        }
        written.push(c);
        index = next_char(text, index);
    }
    written
}

/// Which way a value reads: by most of its letters, its markup and character
/// references left out, else right to left (`getEmailValueDirection`).
pub fn email_value_direction(value: &str) -> ReadingDirection {
    let read = if value.contains('<') || value.contains('&') {
        text_reading_direction_by_most_letters(&without_character_references(&remove_html_markup(
            value,
        )))
    } else {
        text_reading_direction_by_most_letters(value)
    };
    read.unwrap_or(ReadingDirection::RightToLeft)
}

/// The elements that make a value a block of its own (`BLOCK_ELEMENT_NAMES`).
const BLOCK_ELEMENT_NAMES: [&str; 17] = [
    "address",
    "blockquote",
    "div",
    "dl",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "li",
    "ol",
    "p",
    "pre",
    "table",
    "ul",
];

/// An element's name in its start tag: "<p class=x>" is "p", "</p>" none
/// (`getStartTagName`).
fn start_tag_name(markup: &str) -> String {
    markup
        .chars()
        .skip(1)
        .take_while(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Trusted HTML laid out the way it reads: a block of its own when it holds blocks,
/// an inline value otherwise (`getEmailHtmlValue`).
pub fn email_html_value(html: &str) -> String {
    if html.is_empty() {
        return String::new();
    }
    let direction = email_value_direction(html).as_str();
    let mut has_block = false;
    replace_html_markup(html, |markup| {
        has_block = has_block || BLOCK_ELEMENT_NAMES.contains(&start_tag_name(markup).as_str());
        String::new()
    });
    if has_block {
        format!("<div dir=\"{direction}\">{html}</div>")
    } else {
        format!("<span dir=\"{direction}\">{html}</span>")
    }
}

/// What `encodeURIComponent` leaves as it is.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// `encodeURIComponent(text)`.
pub fn encode_uri_component(text: &str) -> String {
    utf8_percent_encode(text, URI_COMPONENT).to_string()
}

/// A `mailto:` link to an address, its name and its domain each encoded
/// (`getMailtoHref`).
pub fn mailto_href(address: &str) -> String {
    match address.rfind('@').filter(|at| *at > 0) {
        Some(at) => format!(
            "mailto:{}@{}",
            encode_uri_component(address.get(..at).unwrap_or_default()),
            encode_uri_component(address.get(at + 1..).unwrap_or_default())
        ),
        None => format!("mailto:{}", encode_uri_component(address)),
    }
}

#[cfg(test)]
mod email_words_unit_tests {
    use super::*;

    #[test]
    fn html_markup_walker_handles_repeated_less_than_raw_text_and_unclosed_tags() {
        // Repeated `<` before non-markup (`<<< 5`) and before real markup (`<<<p>hi</p>`)
        let reading = HtmlMarkupReading {
            less_than_as_text: true,
            raw_text_elements: true,
        };
        let stripped =
            replace_html_markup_as("<<< 5 and <<<p>Hello</p>", |_| String::new(), reading);
        assert_eq!(stripped, "<<< 5 and Hello");

        let dir1 = email_html_value("<p>Hello</p>");
        assert!(dir1.starts_with("<div dir="));

        // Raw text elements (`<textarea>`, `<title>`, `<script>`, `<style>`) containing `<`
        // and both closed & unclosed end tags
        let raw_with_lt = "<textarea>a < b << c</textarea><title>x << y</title><script>var z = 1 < 2;</script><style>a > b</style>";
        let raw_stripped = replace_html_markup_as(raw_with_lt, |_| String::new(), reading);
        assert!(raw_stripped.contains("a < b << c"));
        assert!(!raw_stripped.contains("var z"));
        let dir2 = email_html_value(raw_with_lt);
        assert!(dir2.contains("<textarea>"));

        let unclosed_raw = "<textarea>never closed < 1 <textarea>again";
        let unclosed_stripped = replace_html_markup_as(unclosed_raw, |_| String::new(), reading);
        assert!(unclosed_stripped.contains("never closed"));
        let unclosed_hidden = "<script>hidden forever<script>still text";
        assert_eq!(
            replace_html_markup_as(unclosed_hidden, |_| String::new(), reading),
            "hidden foreverstill text"
        );
        let dir3 = email_html_value(unclosed_raw);
        assert!(dir3.contains("never closed"));

        // `starts_markup` edge cases
        assert!(starts_markup(Some(b'a')));
        assert!(starts_markup(Some(b'/')));
        assert!(starts_markup(Some(b'!')));
        assert!(starts_markup(Some(b'?')));
        assert!(!starts_markup(Some(b' ')));
        assert!(!starts_markup(None));
    }
}
