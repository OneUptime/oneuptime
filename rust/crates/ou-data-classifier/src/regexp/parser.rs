//! Reads a JavaScript regular expression the way JavaScript does (Node's
//! `LinearRegExp/Parser.ts`).
//!
//! The grammar is ECMAScript's, Annex B included - the legacy forms Node accepts without the
//! `u` flag: `{` and `]` as plain characters, `\1` as an octal escape when the pattern has no
//! group 1, `\c` without a letter as a backslash, a quantified `(?=...)` - plus the modifier
//! groups of ECMAScript 2025, `(?i:...)` and `(?-i:...)`. With the `u` flag a pattern is read by
//! code points, and takes `\u{...}` and the few `\p{...}` the detectors are written with
//! ([`super::unicode`]).
//!
//! Where Node's parser refuses a back-reference, since its matcher cannot run one, this reads
//! it: the detectors of cards and of MAC addresses have them.

use super::character_set::{CharacterSet, MAX_CODE_POINT, MAX_CODE_UNIT};
use super::syntax::{Assertion, SyntaxNode};
use super::unicode::property_set;

const BACKSLASH: u16 = 0x5c;
const HYPHEN: u16 = 0x2d;

/// How deep groups may sit inside one another (`MAX_GROUP_NESTING`): a pattern nested deeper is
/// refused rather than read by functions that call themselves as deep.
pub const MAX_GROUP_NESTING: usize = 256;

/// Why a pattern is not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternError {
    /// It is no JavaScript regular expression.
    Syntax(&'static str),
    /// It is one, and too large to run or written with what is not read here.
    Unsupported(&'static str),
}

/// The flags that change what a pattern matches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PatternFlags {
    /// `i`
    pub ignore_case: bool,
    /// `m`
    pub multiline: bool,
    /// `s`
    pub dot_all: bool,
    /// `u`
    pub unicode: bool,
}

impl PatternFlags {
    /// The flags a pattern is written with; `g` and `y` say where it is looked for, not what it
    /// matches.
    pub fn read(flags: &str) -> Self {
        Self {
            ignore_case: flags.contains('i'),
            multiline: flags.contains('m'),
            dot_all: flags.contains('s'),
            unicode: flags.contains('u'),
        }
    }
}

/// A pattern read into its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPattern {
    /// The whole pattern.
    pub root: SyntaxNode,
    /// How many capturing groups it has.
    pub capture_count: usize,
}

/// `\d`
pub fn digit_set() -> CharacterSet {
    CharacterSet::from_ranges([(0x30, 0x39)])
}

/// `\w`
pub fn word_set() -> CharacterSet {
    CharacterSet::from_ranges([(0x30, 0x39), (0x41, 0x5a), (0x5f, 0x5f), (0x61, 0x7a)])
}

/// WhiteSpace and LineTerminator, as `\s` reads them.
pub fn space_set() -> CharacterSet {
    CharacterSet::from_ranges([
        (0x09, 0x0d),
        (0x20, 0x20),
        (0xa0, 0xa0),
        (0x1680, 0x1680),
        (0x2000, 0x200a),
        (0x2028, 0x2029),
        (0x202f, 0x202f),
        (0x205f, 0x205f),
        (0x3000, 0x3000),
        (0xfeff, 0xfeff),
    ])
}

/// What ends a line: the dot matches none of it.
pub fn line_terminator_set() -> CharacterSet {
    CharacterSet::from_ranges([(0x0a, 0x0a), (0x0d, 0x0d), (0x2028, 0x2029)])
}

/// The tree of a pattern, or why it has none.
pub fn parse_pattern(source: &[u16], flags: PatternFlags) -> Result<ParsedPattern, PatternError> {
    let (total_captures, has_named_groups) = scan_captures(source);
    let mut parser = Parser {
        source,
        position: 0,
        flags,
        total_captures,
        has_named_groups,
        next_capture: 1,
        depth: 0,
    };
    let root = parser.disjunction()?;
    if parser.position < source.len() {
        // The only thing that stops a disjunction early is a ")" that closes nothing.
        return Err(PatternError::Syntax("Unmatched ')'"));
    }
    Ok(ParsedPattern {
        root,
        capture_count: parser.next_capture - 1,
    })
}

/// How many capturing groups the whole pattern has, and whether any is named: both decide how
/// an escape such as `\1` or `\k` reads.
fn scan_captures(source: &[u16]) -> (usize, bool) {
    let (mut captures, mut named, mut in_class) = (0, false, false);
    let mut index = 0;
    while let Some(&unit) = source.get(index) {
        match unit {
            BACKSLASH => index += 1,
            0x5d if in_class => in_class = false,
            _ if in_class => {}
            0x5b => in_class = true,
            0x28 if source.get(index + 1) != Some(&0x3f) => captures += 1,
            0x28 if source.get(index + 2) == Some(&0x3c)
                && !matches!(source.get(index + 3), Some(&0x3d | &0x21)) =>
            {
                captures += 1;
                named = true;
            }
            _ => {}
        }
        index += 1;
    }
    (captures, named)
}

fn is_decimal_digit(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| (0x30..=0x39).contains(&unit))
}

fn is_octal_digit(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| (0x30..=0x37).contains(&unit))
}

fn is_ascii_letter(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| matches!(unit, 0x41..=0x5a | 0x61..=0x7a))
}

/// A hex digit's value.
pub(crate) fn hex_value(unit: Option<u16>) -> Option<u32> {
    char::from_u32(u32::from(unit?))?.to_digit(16)
}

/// The number decimal digits write, held to what a count can be.
fn decimal(digits: &[u16]) -> u32 {
    digits.iter().fold(0u32, |value, digit| {
        value
            .saturating_mul(10)
            .saturating_add(u32::from(digit.saturating_sub(0x30)))
    })
}

/// A member of a class: one character, or a set such as `\d`.
enum ClassAtom {
    Character(u32),
    Set(CharacterSet),
}

impl ClassAtom {
    fn ranges(&self) -> Vec<(u32, u32)> {
        match self {
            Self::Character(character) => vec![(*character, *character)],
            Self::Set(set) => set.ranges().to_vec(),
        }
    }
}

struct Parser<'a> {
    source: &'a [u16],
    position: usize,
    flags: PatternFlags,
    total_captures: usize,
    has_named_groups: bool,
    next_capture: usize,
    /// How many groups the parser is inside.
    depth: usize,
}

type Parsed<T> = Result<T, PatternError>;

impl Parser<'_> {
    fn peek(&self, offset: usize) -> Option<u16> {
        self.source.get(self.position + offset).copied()
    }

    /// The last character a pattern of these flags reads.
    fn max_character(&self) -> u32 {
        if self.flags.unicode {
            MAX_CODE_POINT
        } else {
            MAX_CODE_UNIT
        }
    }

    /// The character at the position, moved past: a code unit, or a code point with `u`.
    fn take_character(&mut self) -> u32 {
        let Some(unit) = self.peek(0) else { return 0 };
        self.position += 1;
        if self.flags.unicode && (0xd800..0xdc00).contains(&unit) {
            if let Some(low) = self.peek(0).filter(|low| (0xdc00..0xe000).contains(low)) {
                self.position += 1;
                return 0x10000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(low) - 0xdc00);
            }
        }
        u32::from(unit)
    }

    fn disjunction(&mut self) -> Parsed<SyntaxNode> {
        let first = self.alternative()?;
        if self.peek(0) != Some(0x7c) {
            return Ok(first);
        }
        let mut options = vec![first];
        while self.peek(0) == Some(0x7c) {
            self.position += 1;
            options.push(self.alternative()?);
        }
        Ok(SyntaxNode::Alternation(options))
    }

    fn alternative(&mut self) -> Parsed<SyntaxNode> {
        let mut items = Vec::new();
        while !matches!(self.peek(0), None | Some(0x7c | 0x29)) {
            items.push(self.term()?);
        }
        Ok(match items.len() {
            0 => SyntaxNode::Empty,
            1 => items.remove(0),
            _ => SyntaxNode::Sequence(items),
        })
    }

    fn term(&mut self) -> Parsed<SyntaxNode> {
        const NOTHING_TO_REPEAT: PatternError = PatternError::Syntax("Nothing to repeat");
        let multiline = self.flags.multiline;
        let (atom, quantifiable) = match self.peek(0) {
            Some(0x5e) => {
                self.position += 1;
                (SyntaxNode::Assertion(Assertion::Start { multiline }), false)
            }
            Some(0x24) => {
                self.position += 1;
                (SyntaxNode::Assertion(Assertion::End { multiline }), false)
            }
            Some(BACKSLASH) => match self.peek(1) {
                Some(next @ (0x62 | 0x42)) => {
                    self.position += 2;
                    let assertion = if next == 0x62 {
                        Assertion::WordBoundary
                    } else {
                        Assertion::NotWordBoundary
                    };
                    (SyntaxNode::Assertion(assertion), false)
                }
                _ => (self.atom_escape()?, true),
            },
            Some(0x28) => self.group()?,
            Some(0x2e) => {
                self.position += 1;
                let set = if self.flags.dot_all {
                    CharacterSet::from_ranges([(0, self.max_character())])
                } else {
                    line_terminator_set().complement(self.max_character())
                };
                (self.set(set, false), true)
            }
            Some(0x5b) => (self.class()?, true),
            Some(0x2a | 0x2b | 0x3f) => return Err(NOTHING_TO_REPEAT),
            Some(0x7b) if self.braced_quantifier(false)?.is_some() => {
                return Err(NOTHING_TO_REPEAT);
            }
            _ => {
                let character = self.take_character();
                (self.character(character), true)
            }
        };
        let Some((min, max, greedy)) = self.quantifier()? else {
            return Ok(atom);
        };
        if !quantifiable {
            return Err(NOTHING_TO_REPEAT);
        }
        Ok(SyntaxNode::Repeat {
            min,
            max,
            greedy,
            body: Box::new(atom),
        })
    }

    fn character(&self, character: u32) -> SyntaxNode {
        SyntaxNode::Character {
            character,
            ignore_case: self.flags.ignore_case,
        }
    }

    fn set(&self, set: CharacterSet, negate: bool) -> SyntaxNode {
        SyntaxNode::Set {
            set,
            negate,
            ignore_case: self.flags.ignore_case,
        }
    }

    /// `(min, max, greedy)` of a quantifier at the position, moved past.
    fn quantifier(&mut self) -> Parsed<Option<(u32, Option<u32>, bool)>> {
        let (min, max) = match self.peek(0) {
            Some(0x2a) => {
                self.position += 1;
                (0, None)
            }
            Some(0x2b) => {
                self.position += 1;
                (1, None)
            }
            Some(0x3f) => {
                self.position += 1;
                (0, Some(1))
            }
            Some(0x7b) => match self.braced_quantifier(true)? {
                Some(range) => range,
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        let is_lazy = self.peek(0) == Some(0x3f);
        if is_lazy {
            self.position += 1;
        }
        Ok(Some((min, max, !is_lazy)))
    }

    /// `{n}`, `{n,}` or `{n,m}` at the position, or none when what follows the `{` is not one:
    /// it is then a plain `{`. Moves past it only when `consume` is set.
    fn braced_quantifier(&mut self, consume: bool) -> Parsed<Option<(u32, Option<u32>)>> {
        let digits_from = |start: usize| {
            let count = self.source[start.min(self.source.len())..]
                .iter()
                .take_while(|unit| is_decimal_digit(Some(**unit)))
                .count();
            start + count
        };
        let min_start = self.position + 1;
        let mut index = digits_from(min_start);
        if index == min_start {
            return Ok(None);
        }
        let min = decimal(&self.source[min_start..index]);
        let mut max = Some(min);
        if self.source.get(index) == Some(&0x2c) {
            let max_start = index + 1;
            index = digits_from(max_start);
            max = (index > max_start).then(|| decimal(&self.source[max_start..index]));
        }
        if self.source.get(index) != Some(&0x7d) {
            return Ok(None);
        }
        if max.is_some_and(|max| max < min) {
            return Err(PatternError::Syntax(
                "numbers out of order in {} quantifier",
            ));
        }
        if consume {
            self.position = index + 1;
        }
        Ok(Some((min, max)))
    }

    /// A group at the position, and whether a quantifier may follow it.
    fn group(&mut self) -> Parsed<(SyntaxNode, bool)> {
        if self.depth >= MAX_GROUP_NESTING {
            return Err(PatternError::Unsupported("groups nested too deep"));
        }
        self.depth += 1;
        let group = self.group_body();
        self.depth -= 1;
        group
    }

    fn group_body(&mut self) -> Parsed<(SyntaxNode, bool)> {
        if self.peek(1) != Some(0x3f) {
            self.position += 1;
            return Ok((self.capture()?, true));
        }
        match (self.peek(2), self.peek(3)) {
            (Some(0x3a), _) => {
                self.position += 3;
                let body = self.disjunction()?;
                self.expect_close()?;
                Ok((body, true))
            }
            (Some(kind @ (0x3d | 0x21)), _) => {
                self.position += 3;
                // Annex B lets a pattern repeat a look-ahead.
                Ok((self.lookaround(false, kind == 0x21)?, !self.flags.unicode))
            }
            (Some(0x3c), Some(kind @ (0x3d | 0x21))) => {
                self.position += 4;
                Ok((self.lookaround(true, kind == 0x21)?, false))
            }
            (Some(0x3c), _) => {
                let name = self.position + 3;
                let length = self.source[name.min(self.source.len())..]
                    .iter()
                    .position(|unit| *unit == 0x3e)
                    .ok_or(PatternError::Syntax("Invalid capture group name"))?;
                self.position = name + length + 1;
                Ok((self.capture()?, true))
            }
            _ => Ok((self.modifier_group()?, true)),
        }
    }

    fn lookaround(&mut self, behind: bool, negate: bool) -> Parsed<SyntaxNode> {
        let body = Box::new(self.disjunction()?);
        self.expect_close()?;
        Ok(SyntaxNode::Lookaround {
            behind,
            negate,
            body,
        })
    }

    fn capture(&mut self) -> Parsed<SyntaxNode> {
        let index = self.next_capture;
        self.next_capture += 1;
        let body = Box::new(self.disjunction()?);
        self.expect_close()?;
        Ok(SyntaxNode::Group { index, body })
    }

    /// `(?ims-ims:...)`: turns a flag on or off for the part of the pattern inside.
    fn modifier_group(&mut self) -> Parsed<SyntaxNode> {
        const INVALID: PatternError = PatternError::Syntax("Invalid group");
        let mut index = self.position + 2;
        let mut changed: Vec<(u16, bool)> = Vec::new();
        let mut turns_on = true;
        loop {
            match self.source.get(index) {
                Some(0x3a) => break,
                Some(&HYPHEN) if turns_on => turns_on = false,
                Some(&flag @ (0x69 | 0x6d | 0x73))
                    if !changed.iter().any(|(known, _)| *known == flag) =>
                {
                    changed.push((flag, turns_on));
                }
                _ => return Err(INVALID),
            }
            index += 1;
        }
        if changed.is_empty() {
            return Err(INVALID);
        }
        self.position = index + 1;
        let outer = self.flags;
        for (flag, value) in changed {
            match flag {
                0x69 => self.flags.ignore_case = value,
                0x6d => self.flags.multiline = value,
                _ => self.flags.dot_all = value,
            }
        }
        let body = self.disjunction();
        self.flags = outer;
        let body = body?;
        self.expect_close()?;
        Ok(body)
    }

    fn expect_close(&mut self) -> Parsed<()> {
        if self.peek(0) != Some(0x29) {
            return Err(PatternError::Syntax("Unterminated group"));
        }
        self.position += 1;
        Ok(())
    }

    /// At a backslash outside a class, not followed by `b` or `B`.
    fn atom_escape(&mut self) -> Parsed<SyntaxNode> {
        self.position += 1;
        let Some(unit) = self.peek(0) else {
            return Err(PatternError::Syntax("\\ at end of pattern"));
        };
        if let Some(set) = self.class_escape()? {
            return Ok(self.set(set, false));
        }
        if (0x31..=0x39).contains(&unit) {
            // \1 .. \9...: a back-reference when the pattern has that many groups.
            let digits = self.source[self.position..]
                .iter()
                .take_while(|unit| is_decimal_digit(Some(**unit)))
                .count();
            let number = decimal(&self.source[self.position..self.position + digits]);
            let number = usize::try_from(number).unwrap_or(usize::MAX);
            if number <= self.total_captures {
                self.position += digits;
                return Ok(SyntaxNode::BackReference(number));
            }
        }
        if unit == 0x6b && self.has_named_groups {
            return Err(PatternError::Unsupported("a back-reference by name"));
        }
        if unit == 0x63 && !is_ascii_letter(self.peek(1)) {
            // \c without a letter after it: a backslash, and the "c" is read on its own.
            return Ok(self.character(u32::from(BACKSLASH)));
        }
        let character = self.character_escape(false)?;
        Ok(self.character(character))
    }

    /// `\d \D \s \S \w \W`, and `\p{...} \P{...}` with the `u` flag: the escapes that stand for
    /// a set, moved past. None for any other, unmoved.
    fn class_escape(&mut self) -> Parsed<Option<CharacterSet>> {
        let max = self.max_character();
        let set = match self.peek(0) {
            Some(0x64) => digit_set(),
            Some(0x44) => digit_set().complement(max),
            Some(0x73) => space_set(),
            Some(0x53) => space_set().complement(max),
            Some(0x77) => word_set(),
            Some(0x57) => word_set().complement(max),
            Some(kind @ (0x70 | 0x50)) if self.flags.unicode => {
                let start = self.position + 2;
                let length = self.source[start.min(self.source.len())..]
                    .iter()
                    .position(|unit| *unit == 0x7d)
                    .filter(|_| self.peek(1) == Some(0x7b))
                    .ok_or(PatternError::Syntax("Invalid property name"))?;
                let name = String::from_utf16_lossy(&self.source[start..start + length]);
                let set = property_set(&name).ok_or(PatternError::Unsupported(
                    "a Unicode property not read here",
                ))?;
                // The "p" and its name; the closing brace is the one character moved past below.
                self.position = start + length;
                if kind == 0x50 {
                    set.complement(max)
                } else {
                    set
                }
            }
            _ => return Ok(None),
        };
        self.position += 1;
        Ok(Some(set))
    }

    /// The character an escape stands for, the position on what follows the backslash. Moves
    /// past the escape. Inside a class `\b` is a backspace, `\c` may take a digit or `_`, and
    /// there are no back-references.
    fn character_escape(&mut self, in_class: bool) -> Parsed<u32> {
        let Some(unit) = self.peek(0) else {
            return Err(PatternError::Syntax("\\ at end of pattern"));
        };
        let control = match unit {
            0x66 => Some(0x0c),
            0x6e => Some(0x0a),
            0x72 => Some(0x0d),
            0x74 => Some(0x09),
            0x76 => Some(0x0b),
            0x62 if in_class => Some(0x08),
            _ => None,
        };
        if let Some(control) = control {
            self.position += 1;
            return Ok(control);
        }
        match unit {
            0x63 => {
                let letter = self.peek(1).unwrap_or(0);
                self.position += 2;
                Ok(u32::from(letter) % 32)
            }
            0x78 => {
                // \xHH, or an "x"
                let value = hex_value(self.peek(1)).zip(hex_value(self.peek(2)));
                self.position += if value.is_some() { 3 } else { 1 };
                Ok(value.map_or(u32::from(unit), |(high, low)| high * 16 + low))
            }
            0x75 => self.unicode_escape(),
            0x30..=0x37 => Ok(self.legacy_octal()),
            // An identity escape: \8, \9, \., \/, \a, \- ... stand for themselves.
            _ => Ok(self.take_character()),
        }
    }

    /// `\uHHHH`, `\u{...}` with the `u` flag, or a "u".
    fn unicode_escape(&mut self) -> Parsed<u32> {
        if self.flags.unicode && self.peek(1) == Some(0x7b) {
            let mut value = 0u32;
            let mut offset = 2;
            while let Some(digit) = hex_value(self.peek(offset)) {
                value = value.saturating_mul(16).saturating_add(digit);
                offset += 1;
            }
            if offset == 2 || self.peek(offset) != Some(0x7d) || value > MAX_CODE_POINT {
                return Err(PatternError::Syntax("Invalid Unicode escape"));
            }
            self.position += offset + 1;
            return Ok(value);
        }
        let value = (1..=4).try_fold(0u32, |value, offset| {
            Some(value * 16 + hex_value(self.peek(offset))?)
        });
        self.position += if value.is_some() { 5 } else { 1 };
        Ok(value.unwrap_or(0x75))
    }

    /// `\0` to `\377`: up to three octal digits while the value stays within 255.
    fn legacy_octal(&mut self) -> u32 {
        let digit = |unit: Option<u16>| u32::from(unit.unwrap_or(0x30)) - 0x30;
        let first = digit(self.peek(0));
        self.position += 1;
        if !is_octal_digit(self.peek(0)) {
            return first;
        }
        let second = digit(self.peek(0));
        if first <= 3 && is_octal_digit(self.peek(1)) {
            let third = digit(self.peek(1));
            self.position += 2;
            return first * 64 + second * 8 + third;
        }
        self.position += 1;
        first * 8 + second
    }

    fn class(&mut self) -> Parsed<SyntaxNode> {
        self.position += 1;
        let negate = self.peek(0) == Some(0x5e);
        if negate {
            self.position += 1;
        }
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        loop {
            match self.peek(0) {
                None => return Err(PatternError::Syntax("Unterminated character class")),
                Some(0x5d) => {
                    self.position += 1;
                    break;
                }
                _ => {}
            }
            let first = self.class_atom()?;
            let is_range = self.peek(0) == Some(HYPHEN)
                && self.peek(1).is_some()
                && self.peek(1) != Some(0x5d);
            if !is_range {
                pairs.extend(first.ranges());
                continue;
            }
            self.position += 1;
            let second = self.class_atom()?;
            if let (ClassAtom::Character(low), ClassAtom::Character(high)) = (&first, &second) {
                if low > high {
                    return Err(PatternError::Syntax(
                        "Range out of order in character class",
                    ));
                }
                pairs.push((*low, *high));
                continue;
            }
            // [\d-z] without the u flag: \d, "-" and "z".
            pairs.extend(first.ranges());
            pairs.push((u32::from(HYPHEN), u32::from(HYPHEN)));
            pairs.extend(second.ranges());
        }
        Ok(self.set(CharacterSet::from_ranges(pairs), negate))
    }

    fn class_atom(&mut self) -> Parsed<ClassAtom> {
        if self.peek(0) != Some(BACKSLASH) {
            return Ok(ClassAtom::Character(self.take_character()));
        }
        self.position += 1;
        if let Some(set) = self.class_escape()? {
            return Ok(ClassAtom::Set(set));
        }
        match self.peek(0) {
            Some(0x63) => {
                let after = self.peek(1);
                if !is_ascii_letter(after) && !is_decimal_digit(after) && after != Some(0x5f) {
                    // [\c] or [\c-]: a backslash; the "c" is read on its own.
                    return Ok(ClassAtom::Character(u32::from(BACKSLASH)));
                }
            }
            Some(0x6b) if self.has_named_groups => {
                return Err(PatternError::Syntax("Invalid escape"));
            }
            _ => {}
        }
        Ok(ClassAtom::Character(self.character_escape(true)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str, flags: &str) -> Result<ParsedPattern, PatternError> {
        let units: Vec<u16> = source.encode_utf16().collect();
        parse_pattern(&units, PatternFlags::read(flags))
    }

    fn character(letter: char) -> SyntaxNode {
        SyntaxNode::Character {
            character: u32::from(letter),
            ignore_case: false,
        }
    }

    #[test]
    fn a_pattern_is_read_into_its_parts() {
        let parsed = parse("(a)|b{2,3}?", "").map(|parsed| (parsed.root, parsed.capture_count));
        assert_eq!(
            parsed,
            Ok((
                SyntaxNode::Alternation(vec![
                    SyntaxNode::Group {
                        index: 1,
                        body: Box::new(character('a')),
                    },
                    SyntaxNode::Repeat {
                        min: 2,
                        max: Some(3),
                        greedy: false,
                        body: Box::new(character('b')),
                    },
                ]),
                1
            ))
        );
    }

    #[test]
    fn the_legacy_forms_are_plain_characters() {
        for (source, characters) in [
            ("a{", vec!['a', '{']),
            ("a{,2}", vec!['a', '{', ',', '2', '}']),
            ("]", vec![']']),
            ("\\1", vec!['\u{1}']),
            ("\\101", vec!['A']),
            ("\\x4", vec!['x', '4']),
            ("\\x41", vec!['A']),
            ("\\u004", vec!['u', '0', '0', '4']),
            ("\\u0041", vec!['A']),
            ("\\c", vec!['\\', 'c']),
            ("\\cA", vec!['\u{1}']),
            ("\\-\\/\\9", vec!['-', '/', '9']),
        ] {
            let read = parse(source, "").map(|parsed| match parsed.root {
                SyntaxNode::Sequence(items) => items,
                one => vec![one],
            });
            let expected: Vec<SyntaxNode> = characters.into_iter().map(character).collect();
            assert_eq!(read, Ok(expected), "{source}");
        }
    }

    #[test]
    fn a_class_is_read_with_its_ranges_and_escapes() {
        let ranges = |source: &str, flags: &str| match parse(source, flags).map(|p| p.root) {
            Ok(SyntaxNode::Set { set, negate, .. }) => Some((set.ranges().to_vec(), negate)),
            _ => None,
        };
        assert_eq!(
            ranges("[a-c\\d-z\\]-]", ""),
            Some((
                vec![
                    (0x2d, 0x2d),
                    (0x30, 0x39),
                    (0x5d, 0x5d),
                    (0x61, 0x63),
                    (0x7a, 0x7a)
                ],
                false
            ))
        );
        assert_eq!(
            ranges("[^\\b\\cA\\c_]", ""),
            Some((vec![(1, 1), (8, 8), (31, 31)], true))
        );
        // A character that takes two code units is two members, and one with the u flag.
        assert_eq!(
            ranges("[\u{1f600}]", ""),
            Some((vec![(0xd83d, 0xd83d), (0xde00, 0xde00)], false))
        );
        assert_eq!(
            ranges("[\u{1f600}]", "u"),
            Some((vec![(0x1f600, 0x1f600)], false))
        );
        assert_eq!(
            ranges("[\\u{1f600}]", "u"),
            Some((vec![(0x1f600, 0x1f600)], false))
        );
        assert_eq!(ranges(".", "s"), Some((vec![(0, 0xffff)], false)));
        assert_eq!(
            ranges(".", ""),
            Some((
                vec![(0, 9), (0xb, 0xc), (0xe, 0x2027), (0x202a, 0xffff)],
                false
            ))
        );
    }

    #[test]
    fn what_is_no_pattern_is_refused() {
        for source in [
            "(", ")", "(a", "*", "a**", "{2}", "a{3,2}", "[b-a]", "[a", "\\", "^*", "(?<=a)+",
            "(?<a", "(?x:a)", "(?i-i:a)", "(?:", "(?-:a)",
        ] {
            assert!(
                matches!(parse(source, ""), Err(PatternError::Syntax(_))),
                "{source}"
            );
        }
        assert!(matches!(
            parse("(?<n>a)\\k<n>", ""),
            Err(PatternError::Unsupported(_))
        ));
        assert!(matches!(
            parse("\\p{Emoji}", "u"),
            Err(PatternError::Unsupported(_))
        ));
        let deep = format!("{}a{}", "(".repeat(300), ")".repeat(300));
        assert!(matches!(
            parse(&deep, ""),
            Err(PatternError::Unsupported(_))
        ));
    }

    #[test]
    fn a_modifier_group_changes_the_flags_of_its_part_alone() {
        let parsed = parse("a(?i:b)(?-i:c)", "i").map(|parsed| parsed.root);
        let cases = match parsed {
            Ok(SyntaxNode::Sequence(items)) => items
                .iter()
                .map(|item| {
                    matches!(
                        item,
                        SyntaxNode::Character {
                            ignore_case: true,
                            ..
                        }
                    )
                })
                .collect(),
            _ => Vec::new(),
        };
        assert_eq!(cases, [true, true, false]);

        // Modifier flags m/s, negated shorthand classes \D/\W, \f/\v escapes, and syntax errors.
        let ok_pat = "(?m-s:^\\D\\W\\f\\v$)";
        let ok_units: Vec<u16> = ok_pat.encode_utf16().collect();
        assert!(parse_pattern(&ok_units, PatternFlags::read("s")).is_ok());

        for bad in [
            "abc\\",
            "\\p{NotARealProperty}",
            "\\u{110000}",
            "(?<g>a)[\\k<g>]",
        ] {
            let bad_units: Vec<u16> = bad.encode_utf16().collect();
            assert!(
                parse_pattern(&bad_units, PatternFlags::read("u")).is_err(),
                "{bad}"
            );
        }
        // Two-digit octal escape in non-unicode mode (`\12` -> 10) and escaped backslash in class.
        let oct_units: Vec<u16> = r"[\12\\]".encode_utf16().collect();
        assert!(parse_pattern(&oct_units, PatternFlags::read("")).is_ok());
    }
}
