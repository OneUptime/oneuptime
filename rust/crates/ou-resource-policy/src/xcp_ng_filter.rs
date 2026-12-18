//! Xen Orchestra's filter syntax (complex-matcher), as Node's `XcpNgCommandPolicy` reads it, and
//! what makes a filter refused: a term that names no property (it matches every field of an
//! object, its credentials included), a property named after a credential or a free-form bag
//! where passwords and keys live, a regular expression that could take Xen Orchestra unbounded
//! time.
//!
//! The parser walks the filter as JavaScript does, by UTF-16 code unit, so positions, lengths and
//! cuts are the ones Node's refusals name.

use crate::core::{js_trim, utf16_len};

/// The longest filter, and how deeply its groups may nest.
pub const MAX_XO_FILTER_CHARS: usize = 500;
pub const MAX_XO_FILTER_DEPTH: usize = 12;

/// The longest regular expression a filter may hold.
pub const MAX_XO_FILTER_REGEX_CHARS: usize = 128;

/// A word shown inside a refusal, cut so a huge argument cannot flood it (`shorten`): 77 UTF-16
/// code units and "...", as JavaScript's `slice` cuts it. A cut between the two halves of a
/// character leaves U+FFFD, what that half becomes on the wire.
pub fn shorten(text: &str) -> String {
    if utf16_len(text) > 80 {
        let units: Vec<u16> = text.encode_utf16().take(77).collect();
        format!("{}...", String::from_utf16_lossy(&units))
    } else {
        text.to_string()
    }
}

/// A filter as complex-matcher parses it (`XenOrchestraFilterNode`).
#[derive(Debug, Clone, PartialEq)]
pub enum XenOrchestraFilterNode {
    And(Vec<XenOrchestraFilterNode>),
    Or(Vec<XenOrchestraFilterNode>),
    Not(Box<XenOrchestraFilterNode>),
    Comparison {
        operator: String,
        value: f64,
    },
    Property {
        name: String,
        child: Box<XenOrchestraFilterNode>,
    },
    Truthy {
        name: String,
    },
    String {
        value: String,
    },
    Regex {
        pattern: String,
        flags: String,
    },
    Word {
        value: String,
    },
}

/// A filter that cannot be read, and why (`FilterSyntaxError`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct FilterSyntaxError(String);

struct FilterCursor<'a> {
    input: &'a [u16],
    pos: usize,
    depth: usize,
}

impl FilterCursor<'_> {
    fn at(&self, index: usize) -> Option<u16> {
        self.input.get(index).copied()
    }

    fn is(&self, index: usize, ascii: u8) -> bool {
        self.at(index) == Some(u16::from(ascii))
    }
}

/// The text of these UTF-16 code units.
fn text_of(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

/// One code unit as the character JavaScript's `charAt` names, when it is one on its own.
fn char_of(unit: u16) -> Option<char> {
    char::from_u32(u32::from(unit))
}

/// Whether a character has case: `!(ch === ch.toUpperCase() && ch === ch.toLowerCase())`, for
/// one UTF-16 code unit (a lone surrogate has none).
fn is_cased(unit: u16) -> bool {
    let Some(character) = char_of(unit) else {
        return false;
    };
    let own = character.to_string();
    character.to_uppercase().collect::<String>() != own
        || character.to_lowercase().collect::<String>() != own
}

/// complex-matcher's raw string characters: digits, `_ - . $` and cased letters.
fn is_raw_string_character(unit: u16) -> bool {
    matches!(char_of(unit), Some('0'..='9' | '_' | '-' | '.' | '$')) || is_cased(unit)
}

/// `\s` of one code unit.
fn is_whitespace(unit: u16) -> bool {
    char_of(unit).is_some_and(crate::core::is_js_whitespace)
}

fn skip_whitespace(cursor: &mut FilterCursor<'_>) {
    while cursor.at(cursor.pos).is_some_and(is_whitespace) {
        cursor.pos += 1;
    }
}

fn read_raw_string(cursor: &mut FilterCursor<'_>, allow_star: bool) -> Vec<u16> {
    let start = cursor.pos;
    while let Some(unit) = cursor.at(cursor.pos) {
        if !(is_raw_string_character(unit) || (allow_star && unit == u16::from(b'*'))) {
            break;
        }
        cursor.pos += 1;
    }
    cursor
        .input
        .get(start..cursor.pos)
        .unwrap_or_default()
        .to_vec()
}

/// A "quoted string", `None` when there is none here; an unclosed one is refused, never guessed
/// at (`readQuotedString`).
fn read_quoted_string(cursor: &mut FilterCursor<'_>) -> Result<Option<String>, FilterSyntaxError> {
    if !cursor.is(cursor.pos, b'"') {
        return Ok(None);
    }
    let mut index = cursor.pos + 1;
    let mut value: Vec<u16> = Vec::new();
    while let Some(mut unit) = cursor.at(index) {
        index += 1;
        if unit == u16::from(b'"') {
            cursor.pos = index;
            return Ok(Some(text_of(&value)));
        }
        if unit == u16::from(b'\\') {
            let Some(next) = cursor.at(index) else {
                break;
            };
            index += 1;
            unit = next;
        }
        value.push(unit);
    }
    Err(FilterSyntaxError(
        "a quoted string is not closed".to_string(),
    ))
}

/// A regular expression that could take Xen Orchestra's server unbounded time on a long string
/// (`describeUnsafeRegex`): a quantified group that itself holds a quantifier, or a
/// back-reference.
fn describe_unsafe_regex(pattern: &[u16]) -> Option<String> {
    if pattern.len() > MAX_XO_FILTER_REGEX_CHARS {
        return Some(format!(
            "a regular expression of at most {MAX_XO_FILTER_REGEX_CHARS} characters"
        ));
    }
    let is = |index: usize, ascii: u8| pattern.get(index) == Some(&u16::from(ascii));
    // BACK_REFERENCE_REGEX: /\\[1-9]|\\k</
    for index in 0..pattern.len() {
        if is(index, b'\\')
            && (pattern
                .get(index + 1)
                .is_some_and(|unit| (u16::from(b'1')..=u16::from(b'9')).contains(unit))
                || (is(index + 1, b'k') && is(index + 2, b'<')))
        {
            return Some("a regular expression without back-references".to_string());
        }
    }
    let mut openings: Vec<bool> = Vec::new();
    let mut escaped = false;
    let mut in_class = false;
    for index in 0..pattern.len() {
        let unit = pattern.get(index).copied().unwrap_or_default();
        if escaped {
            escaped = false;
            continue;
        }
        if unit == u16::from(b'\\') {
            escaped = true;
            continue;
        }
        if in_class {
            if unit == u16::from(b']') {
                in_class = false;
            }
            continue;
        }
        if unit == u16::from(b'[') {
            in_class = true;
            continue;
        }
        if unit == u16::from(b'(') {
            openings.push(false);
            continue;
        }
        if b"*+{?".iter().any(|ascii| unit == u16::from(*ascii)) {
            let previous = index
                .checked_sub(1)
                .and_then(|before| pattern.get(before).copied());
            // "(?:", "(?=", ... and a lazy "*?" are not quantifiers of their own.
            let ends_quantifier = |unit: u16| b"*+?}".iter().any(|ascii| unit == u16::from(*ascii));
            if unit == u16::from(b'?')
                && previous.is_some_and(|previous| {
                    previous == u16::from(b'(') || ends_quantifier(previous)
                })
            {
                continue;
            }
            openings.fill(true);
            continue;
        }
        if unit == u16::from(b')') {
            let opening = openings.pop();
            let next = pattern.get(index + 1).copied();
            let starts_quantifier =
                next.is_some_and(|next| b"*+{?".iter().any(|ascii| next == u16::from(*ascii)));
            if opening == Some(true) && starts_quantifier {
                return Some(
                    "a regular expression without a repeated group that repeats itself, such as (a+)+"
                        .to_string(),
                );
            }
            if opening == Some(true) {
                // The group's quantifiers belong to the group around it too.
                openings.fill(true);
            }
        }
    }
    None
}

/// Whether JavaScript's `new RegExp(pattern, flags)` takes this pattern, without the `u` flag
/// (Annex B's grammar, which JavaScript engines read such a pattern with, as V8 does): unbalanced
/// groups, an unclosed class, a backslash at the end, nothing to repeat, a braced quantifier out
/// of order or with nothing before it, a class range out of order, an unknown group kind, a
/// modifier group's flags written twice, a capture group's name that is not a name or that two
/// groups which may both take part in a match share, and `\k` without a group's name when the
/// pattern names groups are what it refuses.
pub fn is_valid_js_regex(pattern: &[u16]) -> bool {
    RegexValidator {
        pattern,
        pos: 0,
        names: Vec::new(),
        has_named_groups: has_named_groups(pattern),
    }
    .validate()
}

/// Whether a pattern names a capture group (`(?<name>`), as V8 looks before it reads one.
fn has_named_groups(pattern: &[u16]) -> bool {
    let is = |index: usize, ascii: u8| pattern.get(index) == Some(&u16::from(ascii));
    let mut index = 0;
    let mut in_class = false;
    while index < pattern.len() {
        if is(index, b'\\') {
            index += 2;
            continue;
        }
        if in_class {
            in_class = !is(index, b']');
        } else if is(index, b'[') {
            in_class = true;
        } else if is(index, b'(')
            && is(index + 1, b'?')
            && is(index + 2, b'<')
            && !is(index + 3, b'=')
            && !is(index + 3, b'!')
        {
            return true;
        }
        index += 1;
    }
    false
}

fn hex_value(unit: u16) -> Option<u32> {
    char_of(unit).and_then(|c| c.to_digit(16))
}

struct RegexValidator<'a> {
    pattern: &'a [u16],
    pos: usize,
    /// The names of the capture groups that may take part in a match with what is read next.
    names: Vec<Vec<u32>>,
    has_named_groups: bool,
}

impl RegexValidator<'_> {
    fn at(&self, index: usize) -> Option<u16> {
        self.pattern.get(index).copied()
    }

    fn is(&self, index: usize, ascii: u8) -> bool {
        self.at(index) == Some(u16::from(ascii))
    }

    fn is_one_of(&self, index: usize, ascii: &[u8]) -> bool {
        self.at(index)
            .is_some_and(|unit| ascii.iter().any(|one| unit == u16::from(*one)))
    }

    fn validate(mut self) -> bool {
        // A ")" left over closes nothing.
        self.disjunction() && self.pos == self.pattern.len()
    }

    /// Alternatives: a name used in one may be used again in another, never twice in one.
    fn disjunction(&mut self) -> bool {
        let before = self.names.clone();
        let mut after = self.names.clone();
        loop {
            self.names = before.clone();
            if !self.alternative() {
                return false;
            }
            for name in &self.names {
                if !after.contains(name) {
                    after.push(name.clone());
                }
            }
            if self.is(self.pos, b'|') {
                self.pos += 1;
                continue;
            }
            self.names = after;
            return true;
        }
    }

    /// A braced quantifier `{n}`, `{n,}` or `{n,m}` at `index`: its end and bounds.
    fn braced_quantifier(&self, index: usize) -> Option<(usize, u64, Option<u64>)> {
        if !self.is(index, b'{') {
            return None;
        }
        let is_digit = |unit: u16| (u16::from(b'0')..=u16::from(b'9')).contains(&unit);
        let digits = |from: usize| {
            let mut end = from;
            while self.at(end).is_some_and(is_digit) {
                end += 1;
            }
            end
        };
        let number = |from: usize, to: usize| -> u64 {
            self.pattern
                .get(from..to)
                .unwrap_or_default()
                .iter()
                .fold(0u64, |total, unit| {
                    total
                        .saturating_mul(10)
                        .saturating_add(u64::from(unit.saturating_sub(u16::from(b'0'))))
                })
        };
        let first_end = digits(index + 1);
        if first_end == index + 1 {
            return None;
        }
        let low = number(index + 1, first_end);
        if self.is(first_end, b'}') {
            return Some((first_end + 1, low, Some(low)));
        }
        if !self.is(first_end, b',') {
            return None;
        }
        let second_end = digits(first_end + 1);
        if !self.is(second_end, b'}') {
            return None;
        }
        let high = (second_end > first_end + 1).then(|| number(first_end + 1, second_end));
        Some((second_end + 1, low, high))
    }

    fn alternative(&mut self) -> bool {
        while self.at(self.pos).is_some() {
            if self.is_one_of(self.pos, b"|)") {
                return true;
            }
            let Some(quantifiable) = self.term() else {
                return false;
            };
            let quantifier = if self.is_one_of(self.pos, b"*+?") {
                Some(self.pos + 1)
            } else if let Some((end, low, high)) = self.braced_quantifier(self.pos) {
                if high.is_some_and(|high| high < low) {
                    return false;
                }
                Some(end)
            } else {
                None
            };
            if let Some(end) = quantifier {
                if !quantifiable {
                    return false;
                }
                self.pos = end;
                if self.is(self.pos, b'?') {
                    self.pos += 1;
                }
            }
        }
        true
    }

    /// One term; whether it may be quantified, `None` when it is no term JavaScript takes.
    fn term(&mut self) -> Option<bool> {
        let unit = self.at(self.pos)?;
        match u8::try_from(unit).ok() {
            Some(b'^' | b'$') => {
                self.pos += 1;
                Some(false)
            }
            Some(b'*' | b'+' | b'?') => None,
            Some(b'{') => {
                // A whole braced quantifier with nothing to repeat is refused; a lone "{" is a
                // literal.
                if self.braced_quantifier(self.pos).is_some() {
                    return None;
                }
                self.pos += 1;
                Some(true)
            }
            Some(b'\\') => self.escape(),
            Some(b'[') => self.class().then_some(true),
            Some(b'(') => self.group(),
            _ => {
                self.pos += 1;
                Some(true)
            }
        }
    }

    fn escape(&mut self) -> Option<bool> {
        let next = self.at(self.pos + 1)?;
        self.pos += 2;
        match u8::try_from(next).ok() {
            // \b and \B are assertions, which are never quantified.
            Some(b'b' | b'B') => Some(false),
            // Where groups are named, \k must name one (\k<name> never gets here).
            Some(b'k') if self.has_named_groups => None,
            _ => Some(true),
        }
    }

    /// One atom of a class at `pos`: its value, `None` for a class escape (\d, \w, \s).
    fn class_atom(&mut self) -> Result<Option<u32>, ()> {
        let unit = self.at(self.pos).ok_or(())?;
        if unit != u16::from(b'\\') {
            self.pos += 1;
            return Ok(Some(u32::from(unit)));
        }
        let escaped = self.at(self.pos + 1).ok_or(())?;
        let value = match u8::try_from(escaped).ok() {
            Some(b'd' | b'D' | b'w' | b'W' | b's' | b'S') => {
                self.pos += 2;
                return Ok(None);
            }
            Some(b'c') => {
                // \c and a letter, a digit or "_" is a control character; else the backslash is
                // itself, and the "c" is the next atom.
                let control = self.at(self.pos + 2).filter(|unit| {
                    char_of(*unit).is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                });
                return Ok(Some(match control {
                    Some(control) => {
                        self.pos += 3;
                        u32::from(control) % 32
                    }
                    None => {
                        self.pos += 1;
                        u32::from(b'\\')
                    }
                }));
            }
            Some(b'x') => {
                let digits = (
                    self.at(self.pos + 2).and_then(hex_value),
                    self.at(self.pos + 3).and_then(hex_value),
                );
                if let (Some(high), Some(low)) = digits {
                    self.pos += 4;
                    return Ok(Some(high * 16 + low));
                }
                u32::from(b'x')
            }
            Some(b'u') => {
                let digits: Option<Vec<u32>> = (2..6)
                    .map(|offset| self.at(self.pos + offset).and_then(hex_value))
                    .collect();
                if let Some(digits) = digits {
                    self.pos += 6;
                    return Ok(Some(
                        digits.iter().fold(0, |total, digit| total * 16 + digit),
                    ));
                }
                u32::from(b'u')
            }
            Some(b'0'..=b'7') => {
                // A legacy octal escape: up to three digits, at most \377.
                let digit = |index: usize| {
                    self.at(index)
                        .filter(|unit| (u16::from(b'0')..=u16::from(b'7')).contains(unit))
                        .map(|unit| u32::from(unit - u16::from(b'0')))
                };
                let first = u32::from(escaped - u16::from(b'0'));
                let mut value = first;
                let mut length = 1;
                if let Some(second) = digit(self.pos + 2) {
                    value = value * 8 + second;
                    length = 2;
                    if first <= 3 {
                        if let Some(third) = digit(self.pos + 3) {
                            value = value * 8 + third;
                            length = 3;
                        }
                    }
                }
                self.pos += 1 + length;
                return Ok(Some(value));
            }
            Some(b'b') => 0x08,
            Some(b'n') => 0x0a,
            Some(b't') => 0x09,
            Some(b'r') => 0x0d,
            Some(b'f') => 0x0c,
            Some(b'v') => 0x0b,
            _ => u32::from(escaped),
        };
        self.pos += 2;
        Ok(Some(value))
    }

    /// A character class, to its "]", with its ranges running upwards.
    fn class(&mut self) -> bool {
        self.pos += 1;
        if self.is(self.pos, b'^') {
            self.pos += 1;
        }
        loop {
            if self.at(self.pos).is_none() {
                return false;
            }
            if self.is(self.pos, b']') {
                self.pos += 1;
                return true;
            }
            let Ok(low) = self.class_atom() else {
                return false;
            };
            let is_range = self.is(self.pos, b'-')
                && self.at(self.pos + 1).is_some()
                && !self.is(self.pos + 1, b']');
            if !is_range {
                continue;
            }
            self.pos += 1;
            let Ok(high) = self.class_atom() else {
                return false;
            };
            if let (Some(low), Some(high)) = (low, high) {
                if high < low {
                    return false;
                }
            }
        }
    }

    /// A capture group's name, to its ">": its code points, `None` when it is not a name.
    fn group_name(&mut self) -> Option<Vec<u32>> {
        let mut name: Vec<u32> = Vec::new();
        loop {
            let unit = self.at(self.pos)?;
            if unit == u16::from(b'>') {
                self.pos += 1;
                break;
            }
            let code = if unit == u16::from(b'\\') {
                if !self.is(self.pos + 1, b'u') {
                    return None;
                }
                if self.is(self.pos + 2, b'{') {
                    let mut end = self.pos + 3;
                    let mut value: u32 = 0;
                    while let Some(digit) = self.at(end).and_then(hex_value) {
                        value = value.saturating_mul(16).saturating_add(digit);
                        end += 1;
                    }
                    if end == self.pos + 3 || !self.is(end, b'}') || value > 0x10_ffff {
                        return None;
                    }
                    self.pos = end + 1;
                    value
                } else {
                    let digits: Option<Vec<u32>> = (2..6)
                        .map(|offset| self.at(self.pos + offset).and_then(hex_value))
                        .collect();
                    self.pos += 6;
                    digits?.iter().fold(0, |total, digit| total * 16 + digit)
                }
            } else if (0xd800..0xdc00).contains(&unit)
                && self
                    .at(self.pos + 1)
                    .is_some_and(|low| (0xdc00..0xe000).contains(&low))
            {
                let low = self.at(self.pos + 1).unwrap_or_default();
                self.pos += 2;
                0x10000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(low) - 0xdc00)
            } else {
                self.pos += 1;
                u32::from(unit)
            };
            let character = char::from_u32(code)?;
            let is_start = character == '$' || character == '_' || character.is_alphabetic();
            let is_part = is_start
                || character.is_numeric()
                || character == '\u{200c}'
                || character == '\u{200d}';
            if !(if name.is_empty() { is_start } else { is_part }) {
                return None;
            }
            name.push(code);
        }
        (!name.is_empty()).then_some(name)
    }

    /// A modifier group's flags, after "(?" (`(?i:`, `(?-m:`, `(?i-ms:`): whether they are
    /// written right, up to and with the ":".
    fn modifiers(&mut self) -> bool {
        let mut seen: Vec<u16> = Vec::new();
        let mut dash = false;
        let mut added = 0;
        let mut removed = 0;
        loop {
            let Some(unit) = self.at(self.pos) else {
                return false;
            };
            self.pos += 1;
            match u8::try_from(unit).ok() {
                Some(b':') => return !dash || added + removed > 0,
                Some(b'-') if !dash => dash = true,
                Some(b'i' | b'm' | b's') if !seen.contains(&unit) => {
                    seen.push(unit);
                    if dash {
                        removed += 1;
                    } else {
                        added += 1;
                    }
                }
                _ => return false,
            }
        }
    }

    fn group(&mut self) -> Option<bool> {
        self.pos += 1;
        let mut quantifiable = true;
        if self.is(self.pos, b'?') {
            match self
                .at(self.pos + 1)
                .and_then(|unit| u8::try_from(unit).ok())
            {
                Some(b':') => self.pos += 2,
                // A lookahead may be quantified in Annex B.
                Some(b'=' | b'!') => self.pos += 2,
                Some(b'<') if self.is_one_of(self.pos + 2, b"=!") => {
                    self.pos += 3;
                    quantifiable = false;
                }
                Some(b'<') => {
                    self.pos += 2;
                    let name = self.group_name()?;
                    if self.names.contains(&name) {
                        return None;
                    }
                    self.names.push(name);
                }
                Some(b'i' | b'm' | b's' | b'-') => {
                    self.pos += 1;
                    if !self.modifiers() {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        if !self.disjunction() || !self.is(self.pos, b')') {
            return None;
        }
        self.pos += 1;
        Some(quantifiable)
    }
}

/// A /regular expression/, `None` when there is none here (`readRegex`).
fn read_regex(
    cursor: &mut FilterCursor<'_>,
) -> Result<Option<XenOrchestraFilterNode>, FilterSyntaxError> {
    if !cursor.is(cursor.pos, b'/') {
        return Ok(None);
    }
    let mut index = cursor.pos + 1;
    let mut pattern: Vec<u16> = Vec::new();
    let mut escaped = false;
    let mut closed = false;
    // complex-matcher's own loop: a "/" after a backslash belongs to the pattern.
    while let Some(unit) = cursor.at(index) {
        index += 1;
        if unit == u16::from(b'/') && !escaped {
            closed = true;
            break;
        }
        escaped = unit == u16::from(b'\\');
        pattern.push(unit);
    }
    if !closed {
        return Err(FilterSyntaxError(
            "a regular expression is not closed with /".to_string(),
        ));
    }
    let mut flags = String::new();
    if cursor.is(index, b'i') {
        flags.push('i');
        index += 1;
    }
    if let Some(unsafe_reason) = describe_unsafe_regex(&pattern) {
        return Err(FilterSyntaxError(format!(
            "a filter may hold {unsafe_reason}"
        )));
    }
    let shown = text_of(&pattern);
    if !is_valid_js_regex(&pattern) {
        return Err(FilterSyntaxError(format!(
            "/{}/ is not a regular expression",
            shorten(&shown)
        )));
    }
    cursor.pos = index;
    Ok(Some(XenOrchestraFilterNode::Regex {
        pattern: shown,
        flags,
    }))
}

/// A property name: a "quoted string" or a raw string; `None` when there is none.
fn read_property_name(cursor: &mut FilterCursor<'_>) -> Result<Option<String>, FilterSyntaxError> {
    if let Some(quoted) = read_quoted_string(cursor)? {
        return Ok(Some(quoted));
    }
    let raw = read_raw_string(cursor, false);
    Ok((!raw.is_empty()).then(|| text_of(&raw)))
}

/// One or more terms, up to what is not a term.
fn read_terms(
    cursor: &mut FilterCursor<'_>,
) -> Result<Option<Vec<XenOrchestraFilterNode>>, FilterSyntaxError> {
    let mut terms = Vec::new();
    while let Some(term) = read_term(cursor)? {
        terms.push(term);
    }
    Ok((!terms.is_empty()).then_some(terms))
}

/// One term, trying complex-matcher's alternatives in its order (`readTerm`).
fn read_term(
    cursor: &mut FilterCursor<'_>,
) -> Result<Option<XenOrchestraFilterNode>, FilterSyntaxError> {
    if cursor.depth >= MAX_XO_FILTER_DEPTH {
        return Err(FilterSyntaxError(format!(
            "a filter nests at most {MAX_XO_FILTER_DEPTH} levels deep"
        )));
    }
    cursor.depth += 1;
    let term = read_term_alternatives(cursor);
    cursor.depth -= 1;
    term
}

/// JavaScript's `Number(text)` for a raw string (digits, `_ - . $` and cased letters): `None`
/// where it is NaN.
pub fn js_string_to_number(text: &str) -> Option<f64> {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return Some(0.0);
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = trimmed.strip_prefix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return None;
            }
            return Some(digits.chars().fold(0.0f64, |total, c| {
                total * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0))
            }));
        }
    }
    let (sign, unsigned) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    if unsigned == "Infinity" {
        return Some(sign * f64::INFINITY);
    }
    // DecimalDigits [. DecimalDigits] [e[+-]DecimalDigits], or . DecimalDigits [exponent].
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (unsigned.get(..at)?, Some(unsigned.get(at + 1..)?)),
        None => (unsigned, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let all_digits = |text: &str| text.chars().all(|c| c.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !all_digits(whole) || !all_digits(fraction) {
        return None;
    }
    if let Some(exponent) = exponent {
        let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        if digits.is_empty() || !all_digits(digits) {
            return None;
        }
    }
    unsigned.parse::<f64>().ok().map(|value| sign * value)
}

/// JavaScript's `String(number)`.
pub fn js_number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    // The shortest digits that read back as this number, and its exponent.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = i64::try_from(digits.len()).unwrap_or(1);
    let n = exponent.parse::<i64>().unwrap_or(0) + 1;
    let body = if k <= n && n <= 21 {
        format!(
            "{digits}{}",
            "0".repeat(usize::try_from(n - k).unwrap_or(0))
        )
    } else if 0 < n && n <= 21 {
        let (head, tail) = digits.split_at(usize::try_from(n).unwrap_or(0));
        format!("{head}.{tail}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat(usize::try_from(-n).unwrap_or(0)))
    } else {
        let exponent = n - 1;
        let shown = if exponent >= 0 {
            format!("+{exponent}")
        } else {
            exponent.to_string()
        };
        match digits.split_at(1) {
            (first, "") => format!("{first}e{shown}"),
            (first, rest) => format!("{first}.{rest}e{shown}"),
        }
    };
    format!("{sign}{body}")
}

fn read_term_alternatives(
    cursor: &mut FilterCursor<'_>,
) -> Result<Option<XenOrchestraFilterNode>, FilterSyntaxError> {
    let start = cursor.pos;
    let first = cursor.at(start);
    let is_first = |ascii: u8| first == Some(u16::from(ascii));
    // ( term+ )
    if is_first(b'(') {
        cursor.pos += 1;
        skip_whitespace(cursor);
        let terms = read_terms(cursor)?;
        if let Some(terms) = terms {
            if cursor.is(cursor.pos, b')') {
                cursor.pos += 1;
                skip_whitespace(cursor);
                return Ok(Some(XenOrchestraFilterNode::And(terms)));
            }
        }
        cursor.pos = start;
    }
    // |( term+ )
    if is_first(b'|') {
        cursor.pos += 1;
        skip_whitespace(cursor);
        if cursor.is(cursor.pos, b'(') {
            cursor.pos += 1;
            skip_whitespace(cursor);
            let terms = read_terms(cursor)?;
            if let Some(terms) = terms {
                if cursor.is(cursor.pos, b')') {
                    cursor.pos += 1;
                    skip_whitespace(cursor);
                    return Ok(Some(XenOrchestraFilterNode::Or(terms)));
                }
            }
        }
        cursor.pos = start;
    }
    // ! term
    if is_first(b'!') {
        cursor.pos += 1;
        skip_whitespace(cursor);
        if let Some(child) = read_term(cursor)? {
            return Ok(Some(XenOrchestraFilterNode::Not(Box::new(child))));
        }
        cursor.pos = start;
    }
    // <N >N <=N >=N
    if is_first(b'<') || is_first(b'>') {
        let mut operator = if is_first(b'<') { "<" } else { ">" }.to_string();
        cursor.pos += 1;
        if cursor.is(cursor.pos, b'=') {
            operator.push('=');
            cursor.pos += 1;
        }
        let raw = read_raw_string(cursor, false);
        if !raw.is_empty() {
            let raw = text_of(&raw);
            // complex-matcher throws on it: the whole filter is refused.
            let Some(value) = js_string_to_number(&raw) else {
                return Err(FilterSyntaxError(format!(
                    "\"{operator}{}\" compares with something that is not a number",
                    shorten(&raw)
                )));
            };
            skip_whitespace(cursor);
            return Ok(Some(XenOrchestraFilterNode::Comparison { operator, value }));
        }
        cursor.pos = start;
    }
    // name : term
    if let Some(name) = read_property_name(cursor)? {
        skip_whitespace(cursor);
        if cursor.is(cursor.pos, b':') {
            cursor.pos += 1;
            skip_whitespace(cursor);
            if let Some(child) = read_term(cursor)? {
                return Ok(Some(XenOrchestraFilterNode::Property {
                    name,
                    child: Box::new(child),
                }));
            }
        }
    }
    cursor.pos = start;
    // name ?
    if let Some(name) = read_property_name(cursor)? {
        if cursor.is(cursor.pos, b'?') {
            cursor.pos += 1;
            skip_whitespace(cursor);
            return Ok(Some(XenOrchestraFilterNode::Truthy { name }));
        }
    }
    cursor.pos = start;
    // a value
    if let Some(value) = read_quoted_string(cursor)? {
        skip_whitespace(cursor);
        return Ok(Some(XenOrchestraFilterNode::String { value }));
    }
    if let Some(regex) = read_regex(cursor)? {
        skip_whitespace(cursor);
        return Ok(Some(regex));
    }
    let word = read_raw_string(cursor, true);
    if !word.is_empty() {
        skip_whitespace(cursor);
        return Ok(Some(XenOrchestraFilterNode::Word {
            value: text_of(&word),
        }));
    }
    cursor.pos = start;
    Ok(None)
}

/// A filter as Xen Orchestra parses it, or what is wrong with it (`parseXenOrchestraFilter`).
pub fn parse_xen_orchestra_filter(input: &str) -> Result<XenOrchestraFilterNode, String> {
    let units: Vec<u16> = input.encode_utf16().collect();
    if units.len() > MAX_XO_FILTER_CHARS {
        return Err(format!(
            "a filter is at most {MAX_XO_FILTER_CHARS} characters"
        ));
    }
    let mut cursor = FilterCursor {
        input: &units,
        pos: 0,
        depth: 0,
    };
    let parsed = (|| -> Result<Result<XenOrchestraFilterNode, String>, FilterSyntaxError> {
        skip_whitespace(&mut cursor);
        let mut terms = Vec::new();
        while cursor.pos < units.len() {
            let Some(term) = read_term(&mut cursor)? else {
                let rest = text_of(units.get(cursor.pos..).unwrap_or_default());
                return Ok(Err(format!(
                    "the filter cannot be read from \"{}\" on (Xen Orchestra's syntax: name:value, name?, !term, |(a b), (a b), \"quoted\", /regex/)",
                    shorten(&rest)
                )));
            };
            terms.push(term);
        }
        if terms.is_empty() {
            return Ok(Err("the filter is empty".to_string()));
        }
        Ok(Ok(XenOrchestraFilterNode::And(terms)))
    })();
    match parsed {
        Ok(result) => result,
        Err(FilterSyntaxError(message)) => Err(message),
    }
}

/// Property names a filter may never name: free-form bags where passwords, keys and tokens live
/// (`FREE_FORM_PROPERTY_NAMES`).
const FREE_FORM_PROPERTY_NAMES: &[&str] = &[
    "device_config",
    "deviceconfig",
    "xenstoredata",
    "xenstore_data",
    "other",
    "other_config",
    "otherconfig",
    "sm_config",
    "smconfig",
    "pv_args",
    "pv_bootloader",
    "pv_bootloader_args",
    "pv_kernel",
    "pv_ramdisk",
    "pv_legacy_args",
    "bios_strings",
    "biosstrings",
    "platform",
    "notes",
    "params",
    "properties",
    "result",
    "tasks",
    "settings",
    "data",
    "infos",
    "warnings",
    "args",
    "logging",
    "config",
    "configuration",
    "metadata",
    "user_data",
    "userdata",
    "vendor_data",
    "cloud_config",
    "cloudconfig",
    "network_config",
    "networkconfig",
    "environment",
    "env",
];

/// `SECRET_PROPERTY_NAME_REGEX`: `/pass|pwd|secret|token|cred|auth|cert|cookie|private|key|salt|
/// otp|signature|licen[cs]e/i`. Without the `u` flag, the case-insensitive match folds only what
/// folds within ASCII.
fn names_a_credential(name: &str) -> bool {
    let folded = name.to_ascii_lowercase();
    [
        "pass",
        "pwd",
        "secret",
        "token",
        "cred",
        "auth",
        "cert",
        "cookie",
        "private",
        "key",
        "salt",
        "otp",
        "signature",
        "licence",
        "license",
    ]
    .iter()
    .any(|word| folded.contains(word))
}

fn describe_filter_property_problem(name: &str) -> Option<String> {
    let folded = js_trim(name).to_lowercase().replace('-', "_");
    if names_a_credential(name) {
        return Some(format!(
            "\"{}\" names a credential, and a filter on it would test a secret's value without printing it: filter on another property",
            shorten(name)
        ));
    }
    if FREE_FORM_PROPERTY_NAMES.contains(&folded.as_str()) {
        return Some(format!(
            "\"{}\" holds free-form configuration, where passwords and keys live, and a filter on it would test their values without printing them: filter on a named property such as name_label, power_state or tags",
            shorten(name)
        ));
    }
    None
}

/// Why a parsed filter could tell whether a secret holds a value, or `None` when it only matches
/// named, harmless properties (`describeXenOrchestraFilterProblem`).
pub fn describe_xen_orchestra_filter_problem(
    node: &XenOrchestraFilterNode,
    under_property: Option<&str>,
) -> Option<String> {
    match node {
        XenOrchestraFilterNode::And(terms) | XenOrchestraFilterNode::Or(terms) => terms
            .iter()
            .find_map(|term| describe_xen_orchestra_filter_problem(term, under_property)),
        XenOrchestraFilterNode::Not(child) => {
            describe_xen_orchestra_filter_problem(child, under_property)
        }
        XenOrchestraFilterNode::Property { name, child } => describe_filter_property_problem(name)
            .or_else(|| describe_xen_orchestra_filter_problem(child, Some(name))),
        XenOrchestraFilterNode::Truthy { name } => describe_filter_property_problem(name),
        XenOrchestraFilterNode::Comparison { .. }
        | XenOrchestraFilterNode::String { .. }
        | XenOrchestraFilterNode::Regex { .. }
        | XenOrchestraFilterNode::Word { .. } => {
            if under_property.is_some() {
                return None;
            }
            let shown = match node {
                XenOrchestraFilterNode::Comparison { operator, value } => {
                    format!("{operator}{}", js_number_to_string(*value))
                }
                XenOrchestraFilterNode::Regex { pattern, .. } => format!("/{pattern}/"),
                XenOrchestraFilterNode::String { value }
                | XenOrchestraFilterNode::Word { value } => value.clone(),
                _ => String::new(),
            };
            Some(format!(
                "the filter term \"{}\" names no property, and a term with none matches every field of an object, passwords and keys included: name the property (name_label:{})",
                shorten(&shown),
                match node {
                    XenOrchestraFilterNode::Word { value } => shorten(value),
                    _ => "web".to_string(),
                }
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn a_filter_is_read_with_complex_matchers_grammar() {
        assert!(parse_xen_orchestra_filter("power_state:Halted").is_ok());
        assert!(parse_xen_orchestra_filter("!attached?").is_ok());
        assert!(parse_xen_orchestra_filter("|(status:failure status:interrupted)").is_ok());
        assert!(parse_xen_orchestra_filter("name_label:/^web/i size:>=1024").is_ok());
        assert_eq!(
            parse_xen_orchestra_filter("name_label:\"web"),
            Err("a quoted string is not closed".to_string())
        );
        assert_eq!(
            parse_xen_orchestra_filter("name_label:/(a+)+/"),
            Err("a filter may hold a regular expression without a repeated group that repeats itself, such as (a+)+".to_string())
        );
        assert!(parse_xen_orchestra_filter("size:>abc").is_err());
        assert_eq!(
            parse_xen_orchestra_filter("  "),
            Err("the filter is empty".to_string())
        );
        let deep = format!("{}a{}", "(".repeat(13), ")".repeat(13));
        assert!(parse_xen_orchestra_filter(&deep).is_err());
    }

    #[test]
    fn a_term_on_no_property_or_on_a_secret_is_refused() {
        let check = |filter: &str| {
            parse_xen_orchestra_filter(filter)
                .ok()
                .and_then(|node| describe_xen_orchestra_filter_problem(&node, None))
        };
        assert_eq!(check("power_state:Halted"), None);
        assert!(check("hunter2").is_some_and(|problem| problem.contains("names no property")));
        assert!(
            check("device_config:(password:/^h/)")
                .is_some_and(|problem| problem.contains("names a credential")
                    || problem.contains("free-form"))
        );
        assert!(check("PassWord?").is_some_and(|problem| problem.contains("names a credential")));
        assert!(check(">5").is_some_and(|problem| problem.contains("\">5\"")));
    }

    #[test]
    fn javascripts_regex_grammar_and_numbers_are_followed() {
        for valid in [
            "^web", "a{2,3}", "a{,2}", "[a-z]", "(?:x)+", "(?=a)*", "(?<n>a)", "\\d+", "]", "{",
        ] {
            assert!(is_valid_js_regex(&units(valid)), "{valid}");
        }
        for invalid in [
            "(",
            ")",
            "[a",
            "a\\",
            "*a",
            "a**",
            "{2}",
            "a{3,2}",
            "[z-a]",
            "(?x)",
            "^*",
            "(?<=a)*",
            "(?<n>a)(?<n>b)",
        ] {
            assert!(!is_valid_js_regex(&units(invalid)), "{invalid}");
        }
        assert_eq!(js_string_to_number("12"), Some(12.0));
        assert_eq!(js_string_to_number("0x10"), Some(16.0));
        assert_eq!(js_string_to_number("1e3"), Some(1000.0));
        assert_eq!(js_string_to_number("Infinity"), Some(f64::INFINITY));
        assert_eq!(js_string_to_number("1_0"), None);
        assert_eq!(js_string_to_number("-0x1"), None);
        assert_eq!(js_number_to_string(100_000.0), "100000");
        assert_eq!(js_number_to_string(1e21), "1e+21");
        assert_eq!(js_number_to_string(1.5e-7), "1.5e-7");
        assert_eq!(js_number_to_string(0.000_001), "0.000001");
        assert_eq!(js_number_to_string(-2.5), "-2.5");
    }
}
