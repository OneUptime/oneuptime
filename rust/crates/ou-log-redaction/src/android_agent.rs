//! The OneUptime Android agent's redaction, for text OneUptime itself sends to a device (Node's
//! `AndroidAgentRedactor`, `Common/Utils/Host`, which the agent's `Redactor.kt` matches): a log
//! session's note (#9966) is shown on a screen anyone can stand in front of - a kiosk's
//! customer, a store's staff - so it goes through this before it is kept and sent. The same
//! things are replaced with the same markers:
//!
//! - a payment card number (13 to 19 digits of any script, spaces or dashes allowed - and in a
//!   URL `+`, `%20` or `%2B` - a card network's first digit, and the Luhn check passed):
//!   `[card number]`;
//! - an email address, in any script: `[email]`;
//! - a bearer or basic credential: `Bearer [credential]`;
//! - a JSON Web Token: `[token]`;
//! - the value of a secret-sounding name (`password=...`, `"token": "..."`): `password=[redacted]`.
//!
//! A secret inside a longer word is left, and a word is made of ASCII letters, digits and `_`.
//! Node's patterns use look-behinds and look-aheads, which `regex-automata` does not run, so
//! each is read here by hand, place by place, as the patterns read it; the one without them
//! (the secret's name and value) runs on `regex-automata`, anchored at each place a word may
//! start. Text is read by code point; the notes this redacts are at most 200 characters.

use regex_automata::meta::Regex;
use regex_automata::util::captures::Captures;
use regex_automata::{Anchored, Input};
use std::sync::OnceLock;

/// `REDACTOR_MAX_LENGTH`: the text is cut to this many characters first.
pub const REDACTOR_MAX_LENGTH: usize = 256 * 1024;

const REDACTED_CARD: &str = "[card number]";
const REDACTED_EMAIL: &str = "[email]";
const REDACTED_CREDENTIAL: &str = "[credential]";
const REDACTED_TOKEN: &str = "[token]";
const REDACTED: &str = "[redacted]";

const MIN_CARD_DIGITS: usize = 13;
const MAX_CARD_DIGITS: usize = 19;

/// The first of each script's ten decimal digits in the Basic Multilingual Plane (its zero), in
/// order (`DIGIT_ZEROS`): a digit's value is how far it is from its zero.
const DIGIT_ZEROS: &[u32] = &[
    0x0030, 0x0660, 0x06f0, 0x07c0, 0x0966, 0x09e6, 0x0a66, 0x0ae6, 0x0b66, 0x0be6, 0x0c66, 0x0ce6,
    0x0d66, 0x0de6, 0x0e50, 0x0ed0, 0x0f20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80,
    0x1a90, 0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0,
    0xff10,
];

/// The Unicode classes the email patterns read, one character at a time.
struct Classes {
    letter: Regex,
    mark: Regex,
    decimal: Regex,
    latin: Regex,
}

fn classes() -> Option<&'static Classes> {
    static CLASSES: OnceLock<Option<Classes>> = OnceLock::new();
    CLASSES
        .get_or_init(|| {
            Some(Classes {
                letter: Regex::new(r"\A\p{L}\z").ok()?,
                mark: Regex::new(r"\A\p{M}\z").ok()?,
                decimal: Regex::new(r"\A\p{Nd}\z").ok()?,
                latin: Regex::new(r"\A\p{sc=Latin}\z").ok()?,
            })
        })
        .as_ref()
}

fn class_has(class: fn(&Classes) -> &Regex, c: char) -> bool {
    let mut buffer = [0u8; 4];
    classes().is_some_and(|classes| class(classes).is_match(c.encode_utf8(&mut buffer) as &str))
}

fn is_letter(c: char) -> bool {
    class_has(|classes| &classes.letter, c)
}

fn is_mark(c: char) -> bool {
    class_has(|classes| &classes.mark, c)
}

fn is_decimal(c: char) -> bool {
    class_has(|classes| &classes.decimal, c)
}

fn is_latin(c: char) -> bool {
    class_has(|classes| &classes.latin, c)
}

/// A character of a token, a word or a name: ASCII letters, digits, `_` and `-`.
fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// The white space Android's `\s` takes, as the agent writes it.
fn is_android_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{85}' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

/// `AndroidAgentRedactor.redact`.
pub fn redact(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut chars: Vec<char> = Vec::new();
    let mut units = 0;
    for c in text.chars() {
        units += c.len_utf16();
        if units > REDACTOR_MAX_LENGTH {
            break;
        }
        chars.push(c);
    }
    let chars = redact_tokens(&chars);
    let chars = redact_authorizations(&chars);
    let chars = redact_secret_assignments(&chars);
    let chars = redact_addresses(&chars);
    let chars = redact_cards_in(&redact_cards_in(&chars, false), true);
    chars.into_iter().collect()
}

fn push_str(out: &mut Vec<char>, text: &str) {
    out.extend(text.chars());
}

// ---------------------------------------------------------------------------
// JSON Web Tokens
// ---------------------------------------------------------------------------

/// The token whose run of token characters starts at `at`: where its `eyJ` begins - the run's
/// start, or right after the first `-` in the run that one follows - and where it ends, or
/// `None`. The place is settled before the token is read: a token that does not follow it is
/// not looked for further on (the pattern's look-ahead is not backtracked into).
fn token_at(text: &[char], at: usize) -> Option<(usize, usize)> {
    let is_eyj = |place: usize| text.get(place..place + 3) == Some(&['e', 'y', 'J'][..]);
    let mut start = at;
    loop {
        if is_eyj(start) && (start == at || text[start - 1] == '-') {
            break;
        }
        if !text.get(start).copied().is_some_and(is_token_char) {
            return None;
        }
        start += 1;
    }
    let mut place = start + 3;
    for segment in 0..3 {
        let run = text[place..]
            .iter()
            .take_while(|c| is_token_char(**c))
            .count();
        if run < 5 {
            return None;
        }
        place += run;
        if segment < 2 {
            if text.get(place) != Some(&'.') {
                return None;
            }
            place += 1;
        }
    }
    Some((start, place))
}

/// `JWT`: each token, its run's text before it kept.
fn redact_tokens(text: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if at == 0 || !is_token_char(text[at - 1]) {
            if let Some((start, end)) = token_at(text, at) {
                out.extend_from_slice(&text[at..start]);
                push_str(&mut out, REDACTED_TOKEN);
                at = end;
                continue;
            }
        }
        out.push(text[at]);
        at += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Bearer and basic credentials
// ---------------------------------------------------------------------------

/// `AUTHORIZATION`: `bearer` or `basic`, any case, not inside a word, then white space and at
/// least eight characters of a credential.
fn authorization_at(text: &[char], at: usize) -> Option<(usize, usize)> {
    let scheme_length = ["bearer", "basic"].iter().find_map(|scheme| {
        let candidate = text.get(at..at + scheme.len())?;
        candidate
            .iter()
            .zip(scheme.chars())
            .all(|(c, s)| c.eq_ignore_ascii_case(&s))
            .then_some(scheme.len())
    })?;
    let mut place = at + scheme_length;
    let spaces = text[place..]
        .iter()
        .take_while(|c| is_android_space(**c))
        .count();
    if spaces == 0 {
        return None;
    }
    place += spaces;
    let credential = text[place..]
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || "._~+/=-".contains(**c))
        .count();
    (credential >= 8).then_some((at + scheme_length, place + credential))
}

fn redact_authorizations(text: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let word_starts = at == 0 || !(text[at - 1].is_ascii_alphanumeric() || text[at - 1] == '_');
        if word_starts {
            if let Some((scheme_end, end)) = authorization_at(text, at) {
                out.extend_from_slice(&text[at..scheme_end]);
                out.push(' ');
                push_str(&mut out, REDACTED_CREDENTIAL);
                at = end;
                continue;
            }
        }
        out.push(text[at]);
        at += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// The value of a secret-sounding name
// ---------------------------------------------------------------------------

/// `SECRET_ASSIGNMENT`, without its look-behind (read by hand): a secret-sounding name, maybe
/// quoted, `=` or `:`, then its value - a marker, a quoted string, or everything up to a space,
/// a comma, a semicolon, an ampersand or a closing bracket.
fn secret_assignment() -> Option<&'static Regex> {
    static PATTERN: OnceLock<Option<Regex>> = OnceLock::new();
    PATTERN
        .get_or_init(|| {
            let space = r"\t\n\x0B\x0C\r \x{85}\x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}";
            let pattern = format!(
                r#"(?i)(["']?[A-Za-z0-9_-]{{0,40}}?(?:password|passwd|pwd|secret|token|api[_-]?key|apikey|access[_-]?key|private[_-]?key|session[_-]?id|cookie|authorization|credential|pin)["']?[{space}]{{0,8}}[:=][{space}]{{0,8}})(\[(?:token|card number|email|credential|redacted)\]|"[^"]*"|'[^']*'|[^{space},;&)\]}}]+)"#
            );
            Regex::new(&pattern).ok()
        })
        .as_ref()
}

fn redact_secret_assignments(text: &[char]) -> Vec<char> {
    let Some(pattern) = secret_assignment() else {
        return text.to_vec();
    };
    let haystack: String = text.iter().collect();
    // Each character's byte offset, and one past the end.
    let offsets: Vec<usize> = haystack
        .char_indices()
        .map(|(offset, _)| offset)
        .chain(std::iter::once(haystack.len()))
        .collect();
    let mut captures: Captures = pattern.create_captures();
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let word_starts = at == 0 || !is_token_char(text[at - 1]);
        if word_starts {
            let input = Input::new(&haystack)
                .span(offsets[at]..haystack.len())
                .anchored(Anchored::Yes);
            pattern.captures(input, &mut captures);
            if let (Some(whole), Some(name), Some(value)) = (
                captures.get_match(),
                captures.get_group(1),
                captures.get_group(2),
            ) {
                let value_text = &haystack[value.range()];
                let name_text = &haystack[name.range()];
                let is_marker = value_text.starts_with('[') && value_text.ends_with(']');
                let lower = value_text.to_lowercase();
                let kept = value_text.is_empty()
                    || is_marker
                    || value_text == format!("\"{REDACTED}\"")
                    || lower == "bearer"
                    || lower == "basic";
                let end = offsets.partition_point(|offset| *offset < whole.end());
                if kept {
                    out.extend_from_slice(&text[at..end]);
                } else {
                    let quote = value_text
                        .chars()
                        .next()
                        .filter(|c| (*c == '"' || *c == '\'') && value_text.chars().count() >= 2);
                    push_str(&mut out, name_text);
                    out.extend(quote);
                    push_str(&mut out, REDACTED);
                    out.extend(quote);
                }
                at = if end > at { end } else { at + 1 };
                continue;
            }
        }
        out.push(text[at]);
        at += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Email addresses
// ---------------------------------------------------------------------------

/// A label of a domain: letters, marks and digits of any script, and `-`; or, for an address
/// written in ASCII, ASCII ones.
fn is_label_char(c: char, ascii: bool) -> bool {
    if ascii {
        c.is_ascii_alphanumeric() || c == '-'
    } else {
        c == '-' || is_letter(c) || is_mark(c) || is_decimal(c)
    }
}

/// What may follow an address's top-level domain: nothing a name goes on with.
fn ends_address(text: &[char], at: usize) -> bool {
    !text.get(at).copied().is_some_and(is_token_char)
}

/// The end of a top-level domain that starts at `at`, as its alternatives are tried: ASCII
/// letters, then punycode (`xn--...`), then letters and marks of any script.
fn top_level_domain_end(text: &[char], at: usize, ascii: bool) -> Option<usize> {
    let ascii_run = text[at..]
        .iter()
        .take(24)
        .take_while(|c| c.is_ascii_alphabetic())
        .count();
    for length in (2..=ascii_run).rev() {
        if ends_address(text, at + length) {
            return Some(at + length);
        }
    }
    if ascii {
        return None;
    }
    let is_xn = text.get(at..at + 4).is_some_and(|start| {
        start[0].eq_ignore_ascii_case(&'x')
            && start[1].eq_ignore_ascii_case(&'n')
            && start[2] == '-'
            && start[3] == '-'
    });
    if is_xn {
        let body = at + 4;
        let run = text[body..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == '-')
            .count();
        let has_letter = text[body..body + run.min(59)]
            .iter()
            .any(char::is_ascii_alphabetic);
        if has_letter && (1..=59).contains(&run) && ends_address(text, body + run) {
            return Some(body + run);
        }
    }
    let script_run = text[at..]
        .iter()
        .take(24)
        .take_while(|c| is_letter(**c) || is_mark(**c))
        .count();
    (2..=script_run)
        .rev()
        .find(|length| ends_address(text, at + length))
        .map(|length| at + length)
}

/// The end of an address's domain, its `@` at `at`: labels, then a top-level domain, the
/// labels taken as many as can be (the regular expression's greedy repetition) and the
/// top-level domain tried from the last one back.
fn domain_end(text: &[char], at: usize, ascii: bool) -> Option<usize> {
    let label_run = |from: usize| {
        text[from..]
            .iter()
            .take_while(|c| is_label_char(**c, ascii))
            .count()
    };
    let first = label_run(at + 1);
    if !(1..=63).contains(&first) {
        return None;
    }
    let mut place = at + 1 + first;
    let mut domain_starts: Vec<usize> = Vec::new();
    while text.get(place) == Some(&'.') {
        domain_starts.push(place + 1);
        let run = label_run(place + 1);
        if !(1..=63).contains(&run) {
            break;
        }
        place += 1 + run;
    }
    domain_starts
        .iter()
        .rev()
        .find_map(|start| top_level_domain_end(text, *start, ascii))
}

/// `ASCII_EMAIL_ADDRESS` at `at`.
fn ascii_address_at(text: &[char], at: usize) -> Option<usize> {
    let is_local = |c: char| c.is_ascii_alphanumeric() || "._%+-".contains(c);
    if at > 0 && is_local(text[at - 1]) {
        return None;
    }
    let local = text[at..].iter().take_while(|c| is_local(**c)).count();
    if !(1..=64).contains(&local) || text.get(at + local) != Some(&'@') {
        return None;
    }
    domain_end(text, at + local, true)
}

fn is_local_mark(c: char) -> bool {
    is_mark(c) || is_decimal(c) || "._%+-".contains(c)
}

fn is_other_script_letter(c: char) -> bool {
    is_letter(c) && !is_latin(c)
}

/// `EMAIL_ADDRESS` at `at`: a name in Latin letters, or in another script's - never both, so a
/// letter of another script beside an ASCII address is no part of it.
fn address_at(text: &[char], at: usize) -> Option<usize> {
    // A digit right after a digit and a space starts no address: it is a number's next group.
    if at >= 2
        && text[at - 1] == ' '
        && is_decimal(text[at - 2])
        && text.get(at).copied().is_some_and(is_decimal)
    {
        return None;
    }
    let previous = at.checked_sub(1).map(|before| text[before]);
    let is_latin_local = |c: char| is_latin(c) || is_local_mark(c);
    if !previous.is_some_and(is_latin_local) {
        let local = text[at..]
            .iter()
            .take_while(|c| is_latin_local(**c))
            .count();
        if (1..=64).contains(&local) && text.get(at + local) == Some(&'@') {
            if let Some(end) = domain_end(text, at + local, false) {
                return Some(end);
            }
        }
    }
    let other_starts = !previous.is_some_and(|c| is_local_mark(c) || is_other_script_letter(c));
    let has_other_letter = text[at..]
        .iter()
        .take(64)
        .find(|c| !is_local_mark(**c))
        .copied()
        .is_some_and(is_other_script_letter)
        && text[at..].iter().take_while(|c| is_local_mark(**c)).count() <= 63;
    if other_starts && has_other_letter {
        let is_other_local = |c: char| is_other_script_letter(c) || is_local_mark(c);
        let local = text[at..]
            .iter()
            .take_while(|c| is_other_local(**c))
            .count();
        if (1..=64).contains(&local) && text.get(at + local) == Some(&'@') {
            return domain_end(text, at + local, false);
        }
    }
    None
}

/// Where each match of `find` is, read left to right without overlap (`matchAll`).
fn spans_of(text: &[char], find: fn(&[char], usize) -> Option<usize>) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut at = 0;
    while at < text.len() {
        match find(text, at) {
            Some(end) if end > at => {
                spans.push((at, end));
                at = end;
            }
            _ => at += 1,
        }
    }
    spans
}

/// `redactAddresses`: every address replaced, where the ASCII and the any-script readings
/// overlap as one address.
fn redact_addresses(text: &[char]) -> Vec<char> {
    if !text.contains(&'@') {
        return text.to_vec();
    }
    let mut spans = spans_of(text, ascii_address_at);
    spans.extend(spans_of(text, address_at));
    spans.sort_by_key(|(start, _)| *start);
    let Some(&(mut start, mut end)) = spans.first() else {
        return text.to_vec();
    };
    let mut out = Vec::with_capacity(text.len());
    let mut last = 0;
    for &(span_start, span_end) in &spans {
        if span_start < end {
            end = end.max(span_end);
            continue;
        }
        out.extend_from_slice(&text[last..start]);
        push_str(&mut out, REDACTED_EMAIL);
        last = end;
        start = span_start;
        end = span_end;
    }
    out.extend_from_slice(&text[last..start]);
    push_str(&mut out, REDACTED_EMAIL);
    out.extend_from_slice(&text[end..]);
    out
}

// ---------------------------------------------------------------------------
// Card numbers
// ---------------------------------------------------------------------------

/// `zeroOf`: the zero of the script whose decimal digits `c` is one of, when it is one.
fn zero_of(c: char) -> Option<u32> {
    let code = u32::from(c);
    let index = DIGIT_ZEROS.partition_point(|zero| *zero <= code);
    let zero = *DIGIT_ZEROS.get(index.checked_sub(1)?)?;
    (code - zero <= 9).then_some(zero)
}

/// `isDigitOf`: a digit of the number whose digits start at `zero` - of its script, or of any
/// when scripts may mix.
fn is_digit_of(c: char, zero: u32, mixed: bool) -> bool {
    zero_of(c).is_some_and(|own| mixed || own == zero)
}

fn is_hex(c: char) -> bool {
    c.is_ascii_hexdigit()
}

/// `isRightAfterAnEscape`: a place right after `%` and two hex digits.
fn is_right_after_an_escape(text: &[char], at: usize) -> bool {
    at >= 3 && text[at - 3] == '%' && is_hex(text[at - 2]) && is_hex(text[at - 1])
}

/// `isSeparatorEscapeAt`: `%20` or `%2B` at a place.
fn is_separator_escape_at(text: &[char], at: usize) -> bool {
    text.get(at..at + 3).is_some_and(|escape| {
        escape[0] == '%' && escape[1] == '2' && matches!(escape[2], '0' | 'B' | 'b')
    })
}

/// `carriesOn`: an ASCII letter, `_`, `.`, or a digit of the number, carries a number on.
fn carries_on(text: &[char], at: usize, zero: u32, mixed: bool) -> bool {
    text.get(at).is_some_and(|c| {
        c.is_ascii_alphabetic() || *c == '_' || *c == '.' || is_digit_of(*c, zero, mixed)
    })
}

/// `passesLuhnOf`: the Luhn check over the first `count` digits.
fn passes_luhn(values: &[u32], count: usize) -> bool {
    let sum: u32 = values[..count]
        .iter()
        .rev()
        .enumerate()
        .map(|(position, digit)| {
            if position % 2 == 1 {
                let doubled = digit * 2;
                if doubled > 9 {
                    doubled - 9
                } else {
                    doubled
                }
            } else {
                *digit
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// `isCardNumber`: 13 to 19 digits, a card network's first digit (2 to 6), and the Luhn check.
fn is_card_number(values: &[u32], count: usize) -> bool {
    (MIN_CARD_DIGITS..=MAX_CARD_DIGITS).contains(&count)
        && values.first().is_some_and(|first| (2..=6).contains(first))
        && passes_luhn(values, count)
}

/// `CARD_START`: whether a card may start at a place - not right after an ASCII letter, `_`,
/// `.` or `%` (but right after an ASCII digit when the place holds none, or right after a whole
/// escape) - and, when it may, where the run of a card's digits from there ends: 13 to 19
/// digits of any script, each group separated by at most one space, dash, `+`, `%20` or `%2B`.
fn card_run_at(text: &[char], at: usize) -> Option<usize> {
    let previous = at.checked_sub(1).map(|before| text[before]);
    let not_in_word = !previous.is_some_and(|c| c.is_ascii_alphanumeric() || "_.%".contains(c));
    let after_digit = previous.is_some_and(|c| c.is_ascii_digit())
        && !text.get(at).is_some_and(char::is_ascii_digit);
    if !(not_in_word || after_digit || is_right_after_an_escape(text, at)) {
        return None;
    }
    if !text.get(at).copied().is_some_and(is_decimal) {
        return None;
    }
    let mut place = at + 1;
    let mut repetitions = 0;
    while repetitions < 18 {
        let separator = match text.get(place) {
            Some(' ' | '+' | '-') => 1,
            Some('%') if is_separator_escape_at(text, place) => 3,
            _ => 0,
        };
        if separator > 0 && text.get(place + separator).copied().is_some_and(is_decimal) {
            place += separator + 1;
        } else if text.get(place).copied().is_some_and(is_decimal) {
            place += 1;
        } else {
            break;
        }
        repetitions += 1;
    }
    (repetitions >= 12).then_some(place)
}

/// `cardLength`: how much of the text from `start` is a card number - the run up to `end`, or
/// the longest part of it that ends before a separator and passes - or 0.
fn card_length(text: &[char], start: usize, end: usize, mixed: bool) -> usize {
    let Some(zero) = zero_of(text[start]) else {
        return 0;
    };
    let mut values: Vec<u32> = Vec::new();
    let mut parts: Vec<(usize, usize)> = Vec::new();
    let mut run_end = start;
    let mut index = start;
    while index < end {
        let c = text[index];
        if matches!(c, ' ' | '-' | '+') {
            index += 1;
            continue;
        }
        if c == '%' && is_separator_escape_at(text, index) {
            index += 3;
            continue;
        }
        let Some(own_zero) = zero_of(c).filter(|own| mixed || *own == zero) else {
            break;
        };
        if index > run_end {
            parts.push((run_end, values.len()));
        }
        values.push(u32::from(c) - own_zero);
        run_end = index + 1;
        index += 1;
    }
    if !carries_on(text, run_end, zero, mixed) && is_card_number(&values, values.len()) {
        return run_end - start;
    }
    parts
        .iter()
        .rev()
        .find(|(_, digits)| is_card_number(&values, *digits))
        .map_or(0, |(part_end, _)| part_end - start)
}

/// `redactCardsIn`: at each place a card may start, the longest card from there; a place inside
/// a card already taken out is passed over, and so is one inside a longer number.
fn redact_cards_in(text: &[char], mixed: bool) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut last = 0;
    for start in 0..text.len() {
        let Some(run_end) = card_run_at(text, start) else {
            continue;
        };
        if start < last {
            continue;
        }
        if start > 0 && !is_right_after_an_escape(text, start) {
            if let Some(zero) = zero_of(text[start]) {
                if is_digit_of(text[start - 1], zero, mixed) {
                    continue;
                }
            }
        }
        let length = card_length(text, start, run_end, mixed);
        if length > 0 {
            out.extend_from_slice(&text[last..start]);
            push_str(&mut out, REDACTED_CARD);
            last = start + length;
        }
    }
    if last == 0 {
        return text.to_vec();
    }
    out.extend_from_slice(&text[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Every text Node's own redactor tests (`AndroidAgentRedactor.test.ts`, the agent's
    /// `RedactorTest.kt` cases) hand it, with what Node's redactor answered for it.
    const NODE_CASES: &str = include_str!("../fixtures/node_android_redactor_cases.json");

    #[test]
    fn every_text_is_redacted_as_node_redacts_it() {
        let cases: Vec<Value> = serde_json::from_str(NODE_CASES).unwrap_or_default();
        assert!(cases.len() > 100, "{} cases", cases.len());
        let mismatches: Vec<String> = cases
            .iter()
            .filter_map(|case| {
                let input = case["input"].as_str()?;
                let expected = case["output"].as_str()?;
                let actual = redact(input);
                (actual != expected)
                    .then(|| format!("{input:?}\n  node: {expected:?}\n  rust: {actual:?}"))
            })
            .collect();
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }

    #[test]
    fn the_luhn_check_and_the_digits_of_any_script() {
        let values = |digits: &str| -> Vec<u32> {
            digits
                .chars()
                .filter_map(|c| zero_of(c).map(|zero| u32::from(c) - zero))
                .collect()
        };
        assert!(passes_luhn(&values("4111111111111111"), 16));
        assert!(passes_luhn(&values("79927398713"), 11));
        assert!(!passes_luhn(&values("79927398710"), 11));
        assert_eq!(zero_of('\u{0664}'), Some(0x0660));
        assert_eq!(zero_of('x'), None);
        assert_eq!(zero_of('\u{1e951}'), None);
    }
}
