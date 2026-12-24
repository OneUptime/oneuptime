//! The custom pattern "Scrub it" makes for a built-in data type, and whether it holds every one of
//! the type's detectors that need no context (Node's `Utils/Telemetry/ScrubPatternOfDataType.ts`
//! at `9d77202ce4e`).
//!
//! A type with no built-in pattern type of its own - a Polish PESEL, a Brazilian CPF, an ITIN in
//! its groups - gets a Custom Regex rule made of its detectors that need no context. Data
//! Security's coverage counts such a rule for a finding of the type only when its pattern is
//! exactly that one, and ingest reads a number with it as those detectors do
//! ([`detectors_of_scrub_pattern`]), so it is worked out here, once, the way Node works it out:
//! the rules Node's "Scrub it" saved keep counting.
//!
//! None can be made for a type found by field names alone (a person's name), or only by the
//! words around it - nine digits are a routing number only beside "routing" - which a scrub rule
//! cannot read, so its pattern alone would scrub far more than the type; nor for a document's
//! marking ("Confidential"), whose word hidden would not hide the document. A detector's checksum
//! cannot be a pattern: the rule scrubs every value of the type's shape.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::LazyLock;

use ou_data_classifier::data_type_catalog::{
    built_in_data_type, BUSINESS_CONFIDENTIAL, DATA_TYPE_CATALOG,
};
use ou_data_classifier::detector::DataTypeDetector;
use ou_data_classifier::detectors::built_in_detectors_of;
use ou_model_hooks::linear_pattern::{
    check_scrub_rule_custom_regex, PatternCheck, PatternProblemReason,
};

/// The longest custom pattern a rule saves (the column's own length), in UTF-16 code units
/// (`MAX_SCRUB_PATTERN_LENGTH`).
pub const MAX_SCRUB_PATTERN_LENGTH: usize = 500;

/// A count `{n,m}` wider than this is made open `{n,}` when a pattern is too large to run
/// (`MAX_KEPT_REPEAT`).
const MAX_KEPT_REPEAT: u32 = 64;

/// The pattern "Scrub it" makes for a built-in data type, and whether it holds every detector of
/// the type that needs no context: one that does not fit is left out, and what it finds the
/// pattern keeps (`ScrubPatternOfDataType`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrubPatternOfDataType {
    pub pattern: Option<String>,
    /// Every detector of the type that needs no context is a part of it.
    pub is_whole: bool,
}

/// Every built-in type's, made once for the process: some 85 patterns.
static SCRUB_PATTERNS: LazyLock<HashMap<&'static str, ScrubPatternOfDataType>> =
    LazyLock::new(|| {
        DATA_TYPE_CATALOG
            .iter()
            .map(|info| (info.id, make_scrub_pattern(info.id)))
            .collect()
    });

/// Each of those patterns, and the types it is made for: more than one where two types' are the
/// same.
static TYPES_OF_SCRUB_PATTERNS: LazyLock<HashMap<&'static str, Vec<&'static str>>> =
    LazyLock::new(|| {
        let mut types: HashMap<&'static str, Vec<&'static str>> = HashMap::new();
        for (data_type_id, made) in SCRUB_PATTERNS.iter() {
            if let Some(pattern) = &made.pattern {
                types.entry(pattern).or_default().push(data_type_id);
            }
        }
        types
    });

/// `isDigits`: one to six ASCII digits.
fn is_digits(text: &[u16]) -> bool {
    !text.is_empty() && text.len() <= 6 && text.iter().all(|unit| (48..=57).contains(unit))
}

/// The number one to six ASCII digits write.
fn number_of(digits: &[u16]) -> u32 {
    digits
        .iter()
        .fold(0, |number, unit| number * 10 + u32::from(*unit - 48))
}

/// The index of `unit` in `text` from `from` on (`String.prototype.indexOf`).
fn index_of(text: &[u16], unit: u16, from: usize) -> Option<usize> {
    text.get(from..)?
        .iter()
        .position(|found| *found == unit)
        .map(|at| at + from)
}

/// `relaxLongRepeats`: a detector's pattern with every count wider than [`MAX_KEPT_REPEAT`] made
/// open - `{2,8000}` becomes `{2,}`. A count is compiled to as many steps as it allows, which the
/// linear-time matcher refuses past a size; open, it is a loop. It matches longer runs than the
/// detector did, which a scrub rule may: the run still ends where the detector's own look-arounds
/// end it. Counts inside a character class or escaped are left alone. Read in UTF-16 code units,
/// as JavaScript reads the pattern.
pub fn relax_long_repeats(source: &str) -> String {
    const BACKSLASH: u16 = b'\\' as u16;
    const OPEN_CLASS: u16 = b'[' as u16;
    const CLOSE_CLASS: u16 = b']' as u16;
    const OPEN_COUNT: u16 = b'{' as u16;
    const CLOSE_COUNT: u16 = b'}' as u16;
    const COMMA: u16 = b',' as u16;
    let source: Vec<u16> = source.encode_utf16().collect();
    let mut relaxed: Vec<u16> = Vec::with_capacity(source.len());
    let mut in_class = false;
    let mut index = 0;
    while index < source.len() {
        let unit = source[index];
        if unit == BACKSLASH {
            relaxed.extend_from_slice(&source[index..(index + 2).min(source.len())]);
            index += 2;
            continue;
        }
        if in_class {
            in_class = unit != CLOSE_CLASS;
            relaxed.push(unit);
            index += 1;
            continue;
        }
        if unit == OPEN_CLASS {
            in_class = true;
            relaxed.push(unit);
            index += 1;
            continue;
        }
        if unit == OPEN_COUNT {
            let close = index_of(&source, CLOSE_COUNT, index).filter(|close| *close > index);
            let body: &[u16] = close.map_or(&[], |close| &source[index + 1..close]);
            let comma = index_of(body, COMMA, 0).filter(|comma| *comma > 0);
            let (low, high): (&[u16], &[u16]) =
                comma.map_or((&[], &[]), |comma| (&body[..comma], &body[comma + 1..]));
            if let Some(close) = close.filter(|_| {
                is_digits(low)
                    && is_digits(high)
                    && i64::from(number_of(high)) - i64::from(number_of(low))
                        > i64::from(MAX_KEPT_REPEAT)
            }) {
                relaxed.push(OPEN_COUNT);
                relaxed.extend_from_slice(low);
                relaxed.push(COMMA);
                relaxed.push(CLOSE_COUNT);
                index = close + 1;
                continue;
            }
        }
        relaxed.push(unit);
        index += 1;
    }
    String::from_utf16_lossy(&relaxed)
}

/// Whether a check says a pattern is too large to run: what opening its long counts can fix.
fn is_too_large(check: Option<&PatternCheck>) -> bool {
    matches!(
        check,
        Some(PatternCheck::CannotRun(PatternProblemReason::TooLarge))
    )
}

/// `toScrubPatternPiece`: one detector's pattern as a scrub rule's custom pattern runs it - with
/// no flags of its own (ingest compiles every custom pattern with "g" alone), so an i, m or s the
/// detector needs becomes a modifier group `(?i:...)` - or none when it cannot run there: a
/// back-reference, a u flag.
fn to_scrub_pattern_piece(detector: &DataTypeDetector) -> Option<String> {
    let (source, flags) = detector.pattern();
    // `flags.replace("g", "")`: the first g.
    let flags = flags.replacen('g', "", 1);
    let mut modifiers = String::new();
    for flag in flags.chars() {
        match flag {
            'i' | 'm' | 's' => modifiers.push(flag),
            'd' => {}
            _ => return None,
        }
    }
    let piece = if modifiers.is_empty() {
        source.to_string()
    } else {
        format!("(?{modifiers}:{source})")
    };
    let check = check_scrub_rule_custom_regex(Some(&piece));
    if check.is_none() {
        return Some(piece);
    }
    if is_too_large(check.as_ref()) {
        let relaxed = relax_long_repeats(&piece);
        return check_scrub_rule_custom_regex(Some(&relaxed))
            .is_none()
            .then_some(relaxed);
    }
    None
}

/// `joinScrubPatternPieces`: the pieces joined as one pattern a rule runs, or none when they
/// cannot be: each a group, side by side. Two pieces that each run alone may make a pattern too
/// large for the linear-time matcher together, so then their long counts are made open, as one
/// piece's are.
fn join_scrub_pattern_pieces(pieces: &[String]) -> Option<String> {
    let joined = match pieces {
        [one] => one.clone(),
        _ => pieces
            .iter()
            .map(|piece| format!("(?:{piece})"))
            .collect::<Vec<_>>()
            .join("|"),
    };
    let check = check_scrub_rule_custom_regex(Some(&joined));
    let pattern = if check.is_none() {
        Some(joined)
    } else if is_too_large(check.as_ref()) {
        let relaxed = relax_long_repeats(&joined);
        check_scrub_rule_custom_regex(Some(&relaxed))
            .is_none()
            .then_some(relaxed)
    } else {
        None
    };
    pattern.filter(|pattern| pattern.encode_utf16().count() <= MAX_SCRUB_PATTERN_LENGTH)
}

/// `getContextFreeDetectorsOf`: a type's detectors that find a value with nothing around it -
/// those "Scrub it"'s pattern is made of.
pub fn context_free_detectors_of(data_type_id: &str) -> Vec<&'static DataTypeDetector> {
    built_in_detectors_of(data_type_id)
        .iter()
        .filter(|detector| !detector.requires_context())
        .collect()
}

/// The pattern of a type, made: the type's detectors that need no context, surest first, as many
/// as fit the rule's 500 characters, each checked the way the rule is checked when it is saved.
fn make_scrub_pattern(data_type_id: &str) -> ScrubPatternOfDataType {
    if built_in_data_type(data_type_id).is_some_and(|info| info.category == BUSINESS_CONFIDENTIAL) {
        return ScrubPatternOfDataType::default();
    }
    let mut detectors = context_free_detectors_of(data_type_id);
    // Surest first; a stable sort, as JavaScript's is, keeps the catalog's order among equals.
    detectors.sort_by_key(|detector| Reverse(detector.specificity()));
    let mut pieces: Vec<String> = Vec::new();
    let mut pattern = None;
    for detector in &detectors {
        let Some(piece) = to_scrub_pattern_piece(detector) else {
            continue;
        };
        let mut candidate = pieces.clone();
        candidate.push(piece);
        let Some(joined) = join_scrub_pattern_pieces(&candidate) else {
            continue;
        };
        pieces = candidate;
        pattern = Some(joined);
    }
    let is_whole = pattern.is_some() && pieces.len() == detectors.len();
    ScrubPatternOfDataType { pattern, is_whole }
}

/// `getScrubPatternOfDataType`: the custom pattern "Scrub it" makes for a built-in data type, and
/// whether it holds every one of the type's detectors that need no context. None for a project's
/// own type, or an id no type has.
pub fn scrub_pattern_of_data_type(data_type_id: &str) -> ScrubPatternOfDataType {
    SCRUB_PATTERNS
        .get(data_type_id)
        .cloned()
        .unwrap_or_default()
}

/// The detectors that need no context of each type "Scrub it" makes `pattern` for
/// (`dataTypesOfScrubPattern`, #11565): they check what they find, which the pattern cannot. None
/// for a pattern a person wrote.
pub(crate) fn detectors_of_scrub_pattern(pattern: &str) -> Vec<&'static DataTypeDetector> {
    TYPES_OF_SCRUB_PATTERNS
        .get(pattern)
        .into_iter()
        .flatten()
        .flat_map(|data_type_id| context_free_detectors_of(data_type_id))
        .collect()
}

/// `buildScrubPatternForDataType`: the custom pattern "Scrub it" makes for a built-in data type,
/// or none when none can be made.
pub fn build_scrub_pattern_for_data_type(data_type_id: &str) -> Option<String> {
    scrub_pattern_of_data_type(data_type_id).pattern
}

/// `canBeFoundByContext`: whether a type is found by more than its shape - one of its detectors
/// needs a word beside a value, or takes a whole value of its shape under a field whose name
/// names the type (a US ZIP code beside "zip", a "123" under `cvv`). Then a finding of it may hold
/// values no pattern of the type's shapes finds.
pub fn can_be_found_by_context(data_type_id: &str) -> bool {
    built_in_detectors_of(data_type_id)
        .iter()
        .any(|detector| detector.requires_context() || detector.field_value_pattern().is_some())
}

#[cfg(test)]
mod tests;
