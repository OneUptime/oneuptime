//! A data type's patterns, for the database to narrow a search by (Node's
//! `DetectorPrefilter.ts`).
//!
//! Looking for the telemetry records that carry a finding's data - an IP address in a service's log
//! lines - the database hands over only records that could hold it, and each is still checked here
//! with the detector itself. This turns a type's own detectors into one regular expression
//! ClickHouse can run (RE2).
//!
//! RE2 has no look-arounds and no back-references, and its `\s` and its case folding are not
//! JavaScript's, so the expression is written to match at least everything the detector's pattern
//! matches - more is fine, never less - from the pattern's syntax tree:
//!
//! - a look-behind at the pattern's start and a look-ahead at its end are read as part of the match
//!   - the text is right there - so a type whose words sit in one (cvv: 123) still narrows by them;
//! - every other look-around, and `^`, `$`, `\b` and `\B`, are left out: each only narrows a match;
//! - a back-reference becomes an optional copy of the group it names;
//! - every character class is written out as the code points JavaScript gives it, and a class holding
//!   UTF-16 surrogates takes every character beyond U+FFFF in their place;
//! - a repeat beyond RE2's limit of 1000 has no upper bound, and an expression RE2 would have no
//!   room to compile has no counted repeats;
//! - case-insensitivity is RE2's `(?i)`, which folds at least what JavaScript's i flag does.
//!
//! Anything it cannot write so gives no expression, and the search reads every record with a value
//! there. Nothing here reads a text itself: a scan's own way of ruling texts out is in
//! `text_scanner`.

use crate::detector::DataTypeDetector;
use crate::detectors::built_in_detectors_of;
use crate::digit_readings::DIGIT_ZEROS;
use crate::fullwidth_forms::{FULLWIDTH_FORMS, NUMBER_DASHES};
use crate::regexp::character_set::{CharacterSet, MAX_CODE_POINT, MAX_CODE_UNIT};
use crate::regexp::parser::{parse_pattern, PatternFlags};
use crate::regexp::syntax::SyntaxNode;
use std::sync::LazyLock;

/// RE2's largest repeat count.
const RE2_MAX_REPEAT: u32 = 1_000;

/// The longest expression handed to the database.
pub const MAX_PREFILTER_LENGTH: usize = 32_768;

/// The most instructions an expression's program may be reckoned at. RE2 compiles a counted repeat
/// as that many copies of what it repeats, and refuses a program past the memory it is given - and
/// ClickHouse quotes an expression it refuses, whole, in its error and its query log (#11623).
pub const MAX_PREFILTER_RE2_SIZE: usize = 200_000;

/// What a range of code points past ASCII is reckoned to cost RE2: its UTF-8 bytes' ranges, at most.
const RE2_WIDE_RANGE_SIZE: usize = 16;

const SPACE: u32 = 0x20;
const PLUS: u32 = 0x2b;
const FIRST_SURROGATE: u32 = 0xd800;
const FIRST_LOW_SURROGATE: u32 = 0xdc00;
const LAST_SURROGATE: u32 = 0xdfff;
const FIRST_ASTRAL: u32 = 0x1_0000;

fn hex(code_point: u32) -> String {
    format!("\\x{{{code_point:X}}}")
}

fn hex_range(first: u32, last: u32) -> String {
    if first == last {
        hex(first)
    } else {
        format!("{}-{}", hex(first), hex(last))
    }
}

fn class_of(ranges: impl IntoIterator<Item = (u32, u32)>) -> String {
    let ranges: String = ranges
        .into_iter()
        .map(|(first, last)| hex_range(first, last))
        .collect();
    format!("[{ranges}]")
}

/// What the readings a detector asks for also find in: for each, what a text must hold for the
/// reading to find what the text as written does not.
struct ReadingPrefilters {
    /// An escape, of an ASCII character or a byte of a character's UTF-8 spelling.
    percent_escape: String,
    /// A digit of a script other than ASCII.
    digit_of_every_script: String,
    /// A number's fullwidth sign or separator right beside a digit of any script, or another dash
    /// between two.
    fullwidth_form: String,
    /// Some of a value typed in fullwidth letters.
    fullwidth_letters: String,
}

static READING_PREFILTERS: LazyLock<ReadingPrefilters> = LazyLock::new(|| {
    let digits = |zeros: &[u16]| {
        class_of(
            zeros
                .iter()
                .map(|zero| (u32::from(*zero), u32::from(*zero) + 9)),
        )
    };
    let units = |units: &[u16]| {
        class_of(
            units
                .iter()
                .map(|unit| (u32::from(*unit), u32::from(*unit))),
        )
    };
    let any_digit = digits(&DIGIT_ZEROS);
    let form = units(&FULLWIDTH_FORMS);
    let dash = units(&NUMBER_DASHES);
    let letter = r"[\x{FF21}-\x{FF3A}\x{FF41}-\x{FF5A}]";
    let letter_or_digit = r"[0-9A-Za-z\x{FF10}-\x{FF19}]";
    ReadingPrefilters {
        percent_escape: r"\x{25}[0-9A-Fa-f][0-9A-Fa-f]".to_string(),
        digit_of_every_script: digits(DIGIT_ZEROS.get(1..).unwrap_or_default()),
        fullwidth_form: format!("{form}{any_digit}|{any_digit}{form}|{any_digit}{dash}{any_digit}"),
        fullwidth_letters: [
            format!(r"{letter}[\x{{FF10}}-\x{{FF19}}\x{{FF20}}-\x{{FF3A}}\x{{FF41}}-\x{{FF5A}}]"),
            format!(r"[\x{{FF10}}-\x{{FF19}}\x{{FF20}}]{letter}"),
            format!(r"\x{{FF20}}{letter_or_digit}"),
            format!(r"{letter_or_digit}\x{{FF20}}"),
        ]
        .join("|"),
    }
});

/// How many instructions RE2 compiles an expression to, at least, for an expression in the syntax
/// this module writes. The reckoning counts high: an ASCII character is one instruction, as it is
/// to RE2, and a range past ASCII, or a negated set, sixteen.
fn re2_program_size(expression: &str) -> usize {
    let characters: Vec<char> = expression.chars().collect();
    SizeReader {
        expression: &characters,
        index: 0,
    }
    .alternation(false)
}

/// The ASCII letters whose other cases are past ASCII: K and k (the Kelvin sign), S and s (the long
/// s).
fn folds_past_ascii(first: u32, last: u32) -> bool {
    [0x4b, 0x6b, 0x53, 0x73]
        .iter()
        .any(|letter| (first..=last).contains(letter))
}

struct SizeReader<'a> {
    expression: &'a [char],
    index: usize,
}

impl SizeReader<'_> {
    fn peek(&self, offset: usize) -> Option<char> {
        self.expression.get(self.index + offset).copied()
    }

    fn is_at(&self, literal: &str) -> bool {
        literal
            .chars()
            .enumerate()
            .all(|(offset, character)| self.peek(offset) == Some(character))
    }

    /// The text up to a character, both moved past.
    fn take_to(&mut self, end: char) -> String {
        let rest = self.expression.get(self.index..).unwrap_or_default();
        let length = rest
            .iter()
            .position(|character| *character == end)
            .unwrap_or(rest.len());
        self.index += length + 1;
        rest.iter().take(length).collect()
    }

    fn code_point(&mut self) -> u32 {
        if self.is_at("\\x{") {
            self.index += 3;
            return u32::from_str_radix(&self.take_to('}'), 16).unwrap_or(0);
        }
        let character = self.peek(0).map_or(0, u32::from);
        self.index += 1;
        character
    }

    fn set(&mut self, ignore_case: bool) -> usize {
        self.index += 1;
        let negate = self.peek(0) == Some('^');
        self.index += usize::from(negate);
        let (mut size, mut ranges, mut folds) = (0usize, 0usize, false);
        while self.peek(0).is_some_and(|character| character != ']') {
            let first = self.code_point();
            let mut last = first;
            if self.peek(0) == Some('-') && self.peek(1) != Some(']') {
                self.index += 1;
                last = self.code_point();
            }
            size += if last <= 0x7f { 1 } else { RE2_WIDE_RANGE_SIZE };
            ranges += 1;
            folds |= folds_past_ascii(first, last);
        }
        self.index += 1;
        if negate {
            // A negated set is its complement: a range more, past ASCII.
            (ranges + 1) * RE2_WIDE_RANGE_SIZE
        } else if ignore_case {
            // Folded, each range takes its other case, and k and s ones past ASCII too.
            size * 2 + if folds { RE2_WIDE_RANGE_SIZE } else { 0 }
        } else {
            size
        }
    }

    /// An atom, as its quantifier, if any, repeats it.
    fn quantified(&mut self, atom: usize) -> usize {
        match self.peek(0) {
            Some('*' | '+' | '?') => {
                self.index += 1;
                atom.saturating_add(1)
            }
            Some('{') => {
                self.index += 1;
                let counts = self.take_to('}');
                let number = |text: &str| text.parse::<usize>().unwrap_or(0);
                match counts.split_once(',') {
                    None => atom.saturating_mul(number(&counts)),
                    Some((low, "")) => atom
                        .saturating_mul(number(low).saturating_add(1))
                        .saturating_add(1),
                    Some((low, high)) => atom
                        .saturating_mul(number(high))
                        .saturating_add(number(high).saturating_sub(number(low))),
                }
            }
            _ => atom,
        }
    }

    fn alternation(&mut self, ignore_case: bool) -> usize {
        let mut size = 0usize;
        while let Some(character) = self.peek(0).filter(|character| *character != ')') {
            let atom = match character {
                '|' => {
                    size = size.saturating_add(1);
                    self.index += 1;
                    continue;
                }
                '(' => {
                    self.index += 1;
                    let mut inside = ignore_case;
                    if self.peek(0) == Some('?') {
                        match self.take_to(':').as_str() {
                            "?i" => inside = true,
                            "?-i" => inside = false,
                            _ => {}
                        }
                    }
                    let body = self.alternation(inside);
                    self.index += 1;
                    body
                }
                '[' => self.set(ignore_case),
                '.' => {
                    self.index += 1;
                    3 * RE2_WIDE_RANGE_SIZE
                }
                '\\' if !self.is_at("\\x{") => {
                    self.index += 2;
                    // \p{Greek}: the name's braces are no repeat.
                    let is_name = self.peek(0) == Some('{')
                        && !self.peek(1).is_some_and(|next| next.is_ascii_digit());
                    if is_name {
                        self.take_to('}');
                    }
                    4 * RE2_WIDE_RANGE_SIZE
                }
                _ => {
                    let code_point = self.code_point();
                    let is_letter = matches!(code_point, 0x41..=0x5a | 0x61..=0x7a);
                    match code_point {
                        0x80.. => 4,
                        letter if ignore_case && folds_past_ascii(letter, letter) => {
                            RE2_WIDE_RANGE_SIZE
                        }
                        _ if ignore_case && is_letter => 2,
                        _ => 1,
                    }
                }
            };
            size = size.saturating_add(self.quantified(atom));
        }
        size
    }
}

/// The expression with each counted repeat loosened to the `*` or `+` RE2 compiles as one copy.
fn without_counts(expression: &str) -> String {
    let mut loosened = String::with_capacity(expression.len());
    let mut rest = expression;
    while let Some(at) = rest.find(['\\', '{']) {
        let (before, from) = rest.split_at(at);
        loosened.push_str(before);
        // An escape, its braces and all, is no count.
        if let Some(escaped) = from.strip_prefix('\\') {
            let length = if let Some(code) = escaped.strip_prefix("x{") {
                code.find('}').map_or(1, |end| end + 3)
            } else {
                escaped.chars().next().map_or(0, char::len_utf8)
            };
            let (escape, after) = from.split_at(1 + length);
            loosened.push_str(escape);
            rest = after;
            continue;
        }
        let end = from.find('}').unwrap_or(from.len() - 1);
        let (count, after) = from.split_at(end + 1);
        let low = count
            .trim_matches(['{', '}'])
            .split(',')
            .next()
            .unwrap_or_default();
        match low.parse::<u64>() {
            Ok(0) => loosened.push('*'),
            Ok(_) => loosened.push('+'),
            Err(_) => loosened.push_str(count),
        }
        rest = after;
    }
    loosened.push_str(rest);
    loosened
}

/// The expression, or - when RE2 would have no room for its program - the same with each counted
/// repeat loosened: none when even that has no room.
fn within_re2_program_size(expression: String, max_size: usize) -> Option<String> {
    if re2_program_size(&expression) <= max_size {
        return Some(expression);
    }
    let loosened = without_counts(&expression);
    (re2_program_size(&loosened) <= max_size).then_some(loosened)
}

/// A pattern that cannot be written for RE2.
struct NotWritable;

type Written = Result<String, NotWritable>;

/// A class's members as RE2 writes them: the code points JavaScript gives it, surrogates taken out -
/// for a class written as itself, every character beyond U+FFFF takes their place.
fn write_set(set: &CharacterSet, negate: bool) -> Written {
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    let mut had_surrogates = false;
    for &(first, last) in set.ranges() {
        if last < FIRST_SURROGATE || first > LAST_SURROGATE {
            ranges.push((first, last));
            continue;
        }
        had_surrogates = true;
        ranges.push((first, FIRST_SURROGATE - 1));
        ranges.push((LAST_SURROGATE + 1, last));
    }
    ranges.retain(|(first, last)| first <= last);
    if negate {
        // [^...] in RE2 takes every character beyond U+FFFF already.
        return Ok(if ranges.is_empty() {
            "(?s:.)".to_string()
        } else {
            class_of(ranges).replacen('[', "[^", 1)
        });
    }
    if had_surrogates {
        ranges.push((FIRST_ASTRAL, MAX_CODE_POINT));
    }
    if ranges.is_empty() {
        // A class of nothing: the pattern can match nothing, and is no prefilter.
        return Err(NotWritable);
    }
    Ok(class_of(ranges))
}

fn with_case(text: String, ignore_case: bool, outer_ignore_case: bool) -> String {
    if ignore_case == outer_ignore_case || text.is_empty() {
        text
    } else if ignore_case {
        format!("(?i:{text})")
    } else {
        format!("(?-i:{text})")
    }
}

/// A repeat's counts as RE2 writes them, and what RE2 counts them as against its budget: the upper
/// bound of {n} and {m,n}, the lower of {m,} - and nothing for *, + and ?.
fn quantifier(min: u32, max: Option<u32>) -> (String, u32) {
    let low = min.min(RE2_MAX_REPEAT);
    match max.filter(|max| *max <= RE2_MAX_REPEAT) {
        None if low == 0 => ("*".to_string(), 0),
        None if low == 1 => ("+".to_string(), 0),
        None => (format!("{{{low},}}"), low),
        Some(1) if low == 0 => ("?".to_string(), 0),
        Some(high) if low == high => (format!("{{{low}}}"), low),
        Some(high) => (format!("{{{low},{high}}}"), high),
    }
}

fn literal(code_point: u32) -> String {
    char::from_u32(code_point)
        .filter(char::is_ascii_alphanumeric)
        .map_or_else(|| hex(code_point), String::from)
}

fn is_surrogate(code_unit: u32) -> bool {
    (FIRST_SURROGATE..=LAST_SURROGATE).contains(&code_unit)
}

/// A node as RE2 writes it. `budget`: what is left of the 1000 RE2 takes nested repeats to count
/// between them - "invalid repetition size" past it - so a repeat that would spend the last of it
/// is written as the * or + RE2 does not count.
fn write_node(node: &SyntaxNode, outer_ignore_case: bool, budget: u32) -> Written {
    Ok(match node {
        SyntaxNode::Empty | SyntaxNode::Assertion(_) | SyntaxNode::Lookaround { .. } => {
            String::new()
        }
        SyntaxNode::Character {
            character,
            ignore_case,
        } => {
            let written = if is_surrogate(*character) {
                class_of([(FIRST_ASTRAL, MAX_CODE_POINT)])
            } else {
                literal(*character)
            };
            with_case(written, *ignore_case, outer_ignore_case)
        }
        SyntaxNode::Set {
            set,
            negate,
            ignore_case,
        } => with_case(write_set(set, *negate)?, *ignore_case, outer_ignore_case),
        SyntaxNode::Group { body, .. } => {
            let body = write_node(body, outer_ignore_case, budget)?;
            if body.is_empty() {
                body
            } else {
                format!("(?:{body})")
            }
        }
        SyntaxNode::Repeat { min, max, body, .. } => {
            let (written, count) = quantifier(*min, *max);
            let left = budget.checked_div(count).unwrap_or(budget);
            let (body, quantifier) = if left == 0 {
                let loose = if *min == 0 { "*" } else { "+" };
                (
                    write_node(body, outer_ignore_case, budget)?,
                    loose.to_string(),
                )
            } else {
                (write_node(body, outer_ignore_case, left)?, written)
            };
            if body.is_empty() {
                body
            } else {
                format!("(?:{body}){quantifier}")
            }
        }
        SyntaxNode::Alternation(options) => {
            // An option that can match nothing at all makes the whole optional.
            let options: Result<Vec<String>, NotWritable> = options
                .iter()
                .map(|option| write_node(option, outer_ignore_case, budget))
                .collect();
            format!("(?:{})", options?.join("|"))
        }
        SyntaxNode::Sequence(items) => write_sequence(items, outer_ignore_case, budget)?,
        SyntaxNode::BackReference(_) => return Err(NotWritable),
    })
}

/// A sequence's items one after another, a surrogate pair written as the one character beyond U+FFFF
/// it is.
fn write_sequence(items: &[SyntaxNode], outer_ignore_case: bool, budget: u32) -> Written {
    let mut written = String::new();
    let mut index = 0;
    while let Some(item) = items.get(index) {
        if let (
            SyntaxNode::Character {
                character: high @ FIRST_SURROGATE..FIRST_LOW_SURROGATE,
                ignore_case,
            },
            Some(SyntaxNode::Character {
                character: low @ FIRST_LOW_SURROGATE..=LAST_SURROGATE,
                ignore_case: low_ignores_case,
            }),
        ) = (item, items.get(index + 1))
        {
            if ignore_case == low_ignores_case {
                let code_point =
                    FIRST_ASTRAL + (high - FIRST_SURROGATE) * 0x400 + (low - FIRST_LOW_SURROGATE);
                written.push_str(&with_case(hex(code_point), *ignore_case, outer_ignore_case));
                index += 2;
                continue;
            }
        }
        written.push_str(&write_node(item, outer_ignore_case, budget)?);
        index += 1;
    }
    Ok(written)
}

/// A pattern whose words sit in a look-behind at its start, or in a look-ahead at its end, keeps
/// them: the text before or after the match is right there, so it can be read as part of it. One
/// look-behind and one look-ahead are kept so - two that start at the same place overlap - and any
/// other look-around is left out.
fn with_edge_lookarounds_read(root: SyntaxNode) -> SyntaxNode {
    let SyntaxNode::Sequence(items) = root else {
        return root;
    };
    let reads_nothing = |item: &SyntaxNode| {
        matches!(
            item,
            SyntaxNode::Lookaround { .. } | SyntaxNode::Assertion(_) | SyntaxNode::Empty
        )
    };
    let (Some(first), Some(last)) = (
        items.iter().position(|item| !reads_nothing(item)),
        items.iter().rposition(|item| !reads_nothing(item)),
    ) else {
        return SyntaxNode::Sequence(items);
    };
    let read = |items: &[SyntaxNode], is_behind: bool| {
        items.iter().find_map(|item| match item {
            SyntaxNode::Lookaround {
                behind,
                negate: false,
                body,
            } if *behind == is_behind => Some(SyntaxNode::Group {
                index: 0,
                body: body.clone(),
            }),
            _ => None,
        })
    };
    let before = read(&items[..first], true);
    let after = read(&items[last + 1..], false);
    SyntaxNode::Sequence(
        before
            .into_iter()
            .chain(items[first..=last].iter().cloned())
            .chain(after)
            .collect(),
    )
}

/// Whether a node can match the empty text, as it is written for RE2: an expression that can is no
/// narrowing at all.
fn can_match_empty(node: &SyntaxNode) -> bool {
    match node {
        SyntaxNode::Character { .. } | SyntaxNode::Set { .. } => false,
        SyntaxNode::Group { body, .. } => can_match_empty(body),
        SyntaxNode::Repeat { min, body, .. } => *min == 0 || can_match_empty(body),
        SyntaxNode::Alternation(options) => options.iter().any(can_match_empty),
        SyntaxNode::Sequence(items) => items.iter().all(can_match_empty),
        _ => true,
    }
}

/// A pattern's tree with a "+" taken wherever it takes a space: the expression of what it finds in a
/// text as a URL's query string reads it, each "+" between two characters of a value a space.
fn with_plus_where_space(node: SyntaxNode) -> SyntaxNode {
    let in_all = |nodes: Vec<SyntaxNode>| nodes.into_iter().map(with_plus_where_space).collect();
    match node {
        SyntaxNode::Character {
            character: SPACE,
            ignore_case,
        } => SyntaxNode::Set {
            set: CharacterSet::from_ranges([(SPACE, SPACE), (PLUS, PLUS)]),
            negate: false,
            ignore_case,
        },
        SyntaxNode::Set {
            set,
            negate,
            ignore_case,
        } if set.has(SPACE) != negate && set.has(PLUS) == negate => SyntaxNode::Set {
            // One written [...] gains the "+", one written [^...] stops refusing it.
            set: if negate {
                set.complement(MAX_CODE_UNIT)
                    .union(&CharacterSet::of(PLUS))
                    .complement(MAX_CODE_UNIT)
            } else {
                set.union(&CharacterSet::of(PLUS))
            },
            negate,
            ignore_case,
        },
        SyntaxNode::Group { index, body } => SyntaxNode::Group {
            index,
            body: Box::new(with_plus_where_space(*body)),
        },
        SyntaxNode::Repeat {
            min,
            max,
            greedy,
            body,
        } => SyntaxNode::Repeat {
            min,
            max,
            greedy,
            body: Box::new(with_plus_where_space(*body)),
        },
        SyntaxNode::Lookaround {
            behind,
            negate,
            body,
        } => SyntaxNode::Lookaround {
            behind,
            negate,
            body: Box::new(with_plus_where_space(*body)),
        },
        SyntaxNode::Alternation(options) => SyntaxNode::Alternation(in_all(options)),
        SyntaxNode::Sequence(items) => SyntaxNode::Sequence(in_all(items)),
        node => node,
    }
}

/// A capturing group's text, between its opening and its ")", by its number and its name.
struct GroupText {
    index: usize,
    name: Option<String>,
    inner: String,
}

/// The name of a group or a reference to one, `<name>`, at the start of a text.
fn name_at(text: &str) -> Option<&str> {
    let name = text.strip_prefix('<')?.split('>').next()?;
    let is_name = text.len() > name.len() + 1
        && name.starts_with(|first: char| first.is_ascii_alphabetic() || "_$".contains(first))
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_$".contains(character));
    is_name.then_some(name)
}

/// Each capturing group's text, numbered as JavaScript numbers them. Escapes and classes are stepped
/// over as JavaScript reads them.
fn groups_of(source: &str) -> (Vec<GroupText>, usize) {
    let mut groups = Vec::new();
    let mut open: Vec<(Option<usize>, Option<String>, usize)> = Vec::new();
    let mut count = 0;
    let mut in_class = false;
    let mut characters = source.char_indices();
    while let Some((at, character)) = characters.next() {
        match character {
            '\\' => {
                characters.next();
            }
            ']' if in_class => in_class = false,
            _ if in_class => {}
            '[' => in_class = true,
            '(' => {
                let rest = &source[at + 1..];
                if !rest.starts_with('?') {
                    count += 1;
                    open.push((Some(count), None, at + 1));
                } else if let Some(name) = name_at(&rest[1..]) {
                    count += 1;
                    open.push((Some(count), Some(name.to_string()), at + name.len() + 4));
                } else {
                    open.push((None, None, at + 1));
                }
            }
            ')' => {
                if let Some((Some(index), name, start)) = open.pop() {
                    groups.push(GroupText {
                        index,
                        name,
                        inner: source[start..at].to_string(),
                    });
                }
            }
            _ => {}
        }
    }
    (groups, count)
}

/// How many times back-references inside back-references are followed.
const MAX_BACK_REFERENCE_DEPTH: usize = 8;

/// The pattern with each back-reference - `\1`, `\k<name>` - written as an optional copy of the group
/// it names: the copy matches whatever the group matched, and nothing when the group took no part.
fn expand_back_references(source: &str, depth: usize) -> Written {
    let (groups, count) = groups_of(source);
    if count == 0 {
        return Ok(source.to_string());
    }
    if depth > MAX_BACK_REFERENCE_DEPTH {
        return Err(NotWritable);
    }
    let copy_of = |group: Option<&GroupText>| -> Written {
        match group {
            Some(group) => Ok(format!(
                "(?:{})?",
                expand_back_references(&group.inner, depth + 1)?
            )),
            None => Ok("(?:)".to_string()),
        }
    };
    let has_named = groups.iter().any(|group| group.name.is_some());
    let mut written = String::with_capacity(source.len());
    let mut in_class = false;
    let mut rest = source;
    while let Some(character) = rest.chars().next() {
        if character != '\\' {
            in_class = if in_class {
                character != ']'
            } else {
                character == '['
            };
            written.push(character);
            rest = &rest[character.len_utf8()..];
            continue;
        }
        let after = &rest[1..];
        let digits = after
            .find(|digit: char| !digit.is_ascii_digit())
            .unwrap_or(after.len());
        let number = after[..digits].parse::<usize>().unwrap_or(usize::MAX);
        if !in_class && !after.starts_with('0') && digits > 0 && number <= count {
            written.push_str(&copy_of(groups.iter().find(|group| group.index == number))?);
            rest = &after[digits..];
            continue;
        }
        let name = after.strip_prefix('k').and_then(name_at);
        if let Some(name) = name.filter(|_| !in_class && has_named) {
            // The last group of a name two alternatives share.
            let named = groups
                .iter()
                .rev()
                .find(|group| group.name.as_deref() == Some(name));
            written.push_str(&copy_of(named)?);
            rest = &after[name.len() + 3..];
            continue;
        }
        written.push('\\');
        let next = after.chars().next();
        written.extend(next);
        rest = &after[next.map_or(0, char::len_utf8)..];
    }
    Ok(written)
}

/// A JavaScript pattern as an RE2 expression that matches at least what the pattern matches, or none
/// when it cannot be written so (`toRe2Prefilter`). With `plus_as_space`, it takes a "+" wherever the
/// pattern takes a space, as a query string writes one.
pub fn to_re2_prefilter(
    source: &str,
    flags: &str,
    plus_as_space: bool,
    max_re2_size: usize,
) -> Option<String> {
    if flags.contains('u') || flags.contains('v') {
        return None;
    }
    let flags = PatternFlags::read(flags);
    let expanded: Vec<u16> = expand_back_references(source, 0)
        .ok()?
        .encode_utf16()
        .collect();
    let mut root = with_edge_lookarounds_read(parse_pattern(&expanded, flags).ok()?.root);
    if plus_as_space {
        root = with_plus_where_space(root);
    }
    // An expression that can match the empty text narrows nothing.
    if can_match_empty(&root) {
        return None;
    }
    let written = write_node(&root, flags.ignore_case, RE2_MAX_REPEAT).ok()?;
    if written.is_empty() || written.len() > MAX_PREFILTER_LENGTH {
        return None;
    }
    let written = if flags.ignore_case {
        format!("(?i:{written})")
    } else {
        written
    };
    within_re2_program_size(written, max_re2_size)
}

/// One detector's expression (`getDetectorPrefilter`): the one written by hand for a pattern with
/// Unicode classes, or else its pattern written for RE2. Not the escapes or the digits its readings
/// add: [`data_type_prefilter`] adds those.
fn detector_prefilter(detector: &DataTypeDetector, plus_as_space: bool) -> Option<String> {
    if let Some(prefilter) = detector.0.prefilter {
        return if plus_as_space {
            detector.0.plus_as_space_prefilter.map(str::to_string)
        } else {
            Some(prefilter.to_string())
        };
    }
    let (source, flags) = detector.pattern();
    to_re2_prefilter(source, flags, plus_as_space, MAX_PREFILTER_RE2_SIZE)
}

/// One RE2 expression for every detector of a data type - the built-in ones, or the project's own
/// type's - that matches at least what any of them matches (`getDataTypePrefilter`): none when the
/// type has no detector, or one of them cannot be written so, since the search would then miss what
/// that one finds.
pub fn data_type_prefilter(
    data_type_id: &str,
    custom_detectors: &[DataTypeDetector],
    max_re2_size: usize,
) -> Option<String> {
    let built_in = built_in_detectors_of(data_type_id);
    let detectors: Vec<&DataTypeDetector> = if built_in.is_empty() {
        custom_detectors
            .iter()
            .filter(|detector| detector.data_type_id() == data_type_id)
            .collect()
    } else {
        built_in.iter().collect()
    };
    let readings = &*READING_PREFILTERS;
    let mut expressions: Vec<String> = Vec::new();
    let mut add = |expression: String| {
        if !expressions.contains(&expression) {
            expressions.push(expression);
        }
    };
    for detector in &detectors {
        add(detector_prefilter(detector, false)?);
        let needs = detector.needs();
        // A value written with "+"s for its spaces, as a query string writes them.
        if needs.plus_as_space {
            add(detector_prefilter(detector, true)?);
        }
        for (is_read, expression) in [
            (needs.percent_encoded, &readings.percent_escape),
            (
                needs.digits_of_every_script,
                &readings.digit_of_every_script,
            ),
            (needs.fullwidth_forms, &readings.fullwidth_form),
            (needs.fullwidth_letters, &readings.fullwidth_letters),
        ] {
            if is_read {
                add(expression.clone());
            }
        }
    }
    let combined = match expressions.as_slice() {
        [] => return None,
        [only] => only.clone(),
        several => several
            .iter()
            .map(|expression| format!("(?:{expression})"))
            .collect::<Vec<String>>()
            .join("|"),
    };
    // Each detector's expression has room for its program; all of them together may not.
    if combined.len() > MAX_PREFILTER_LENGTH {
        return None;
    }
    within_re2_program_size(combined, max_re2_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(source: &str, flags: &str) -> Option<String> {
        to_re2_prefilter(source, flags, false, MAX_PREFILTER_RE2_SIZE)
    }

    #[test]
    fn a_pattern_is_written_to_match_at_least_what_it_does() {
        // Each as Node's toRe2Prefilter writes it.
        for (source, flags, expression) in [
            ("(?<![a-z])ab{2,3}(?![0-9])", "g", r"a(?:b){2,3}"),
            (
                "(?<=cvv: )[0-9]{3}",
                "gi",
                r"(?i:(?:cvv\x{3A}\x{20})(?:[\x{30}-\x{39}]){3})",
            ),
            ("([ -])a\\1", "g", r"(?:[\x{20}\x{2D}])a(?:[\x{20}\x{2D}])?"),
            ("a{2000}", "g", r"(?:a){1000,}"),
            ("(?:a{3}){500}", "g", r"(?:(?:a)+){500}"),
            ("[^a]", "g", r"[^\x{61}]"),
            ("\u{1f600}", "g", r"\x{1F600}"),
            ("(?:a|b|)c", "g", r"(?:a|b|)c"),
        ] {
            assert_eq!(
                written(source, flags).as_deref(),
                Some(expression),
                "{source}"
            );
        }
    }

    #[test]
    fn what_narrows_nothing_gives_no_expression() {
        for (source, flags) in [
            ("a*", "g"),
            ("\\p{L}", "gu"),
            ("(", "g"),
            ("^$", "g"),
            ("[]", "g"),
        ] {
            assert_eq!(written(source, flags), None, "{source}");
        }
    }

    #[test]
    fn an_expression_past_res_room_is_loosened_or_left_out() {
        assert_eq!(
            to_re2_prefilter("[a-z]{900}x", "g", false, 500).as_deref(),
            Some(r"(?:[\x{61}-\x{7A}])+x")
        );
        assert_eq!(to_re2_prefilter("abcdefgh", "g", false, 5), None);
        assert_eq!(
            without_counts(r"\x{41}{2}a{0,3}\{[^\x{20}]{5,}"),
            r"\x{41}+a*\{[^\x{20}]+"
        );
    }

    #[test]
    fn a_types_detectors_share_one_expression() {
        assert!(
            data_type_prefilter("email-address", &[], MAX_PREFILTER_RE2_SIZE)
                .is_some_and(|expression| expression.contains(r"\x{40}"))
        );
        assert_eq!(
            data_type_prefilter("person-name", &[], MAX_PREFILTER_RE2_SIZE),
            None
        );

        // Named backreference, negated char class, optional quantifier loosening, and edge lookaround.
        assert!(to_re2_prefilter("(?<g>ab)\\k<g>", "", false, MAX_PREFILTER_RE2_SIZE).is_some());
        assert!(to_re2_prefilter("(?<=foo)bar[^a]?", "", false, MAX_PREFILTER_RE2_SIZE).is_some());
        assert!(to_re2_prefilter("a{0,3}b{1,4}", "", false, MAX_PREFILTER_RE2_SIZE).is_some());
        assert!(to_re2_prefilter("\\1(ab)", "", false, MAX_PREFILTER_RE2_SIZE).is_some());
        assert!(to_re2_prefilter("foo", "u", false, MAX_PREFILTER_RE2_SIZE).is_none());
        // RE2 estimator handles \p{Greek} property escapes and inline flags.
        assert!(re2_program_size(r"(?i:a)(?-i:b)\p{Greek}\d") > 0);
    }
}
