//! What stops a pattern a person writes from being saved as a custom data type's or a scrub
//! rule's (Node's `checkScrubRuleCustomRegex`, `Types/Telemetry/ScrubRule`), with what Node's
//! `Utils/LinearRegExp` refuses of a valid JavaScript regular expression - it matches in time in
//! line with the text, whatever the pattern:
//!
//! - none at all, or only white space;
//! - one that is not a regular expression, in the words JavaScript's `RegExp` says why;
//! - one that cannot run in linear time: a back-reference (`\1`, `\k<name>`), or one too large -
//!   longer than [`MAX_PATTERN_LENGTH`], nesting groups more than [`MAX_GROUP_NESTING`] deep,
//!   compiling to more than [`DEFAULT_MAX_STEPS`] steps of a Thompson automaton (its copy read
//!   backwards on a budget of its own), holding more than [`MAX_LOOKAROUNDS`] look-arounds, or
//!   nesting repeats that can match nothing more than [`MAX_EMPTY_REPEAT_NESTING`] deep;
//! - one that matches empty text, on any of the texts scrubbed values sit among.
//!
//! The pattern is read as Node's `Parser.ts` reads it - ECMAScript's grammar without the `u`
//! flag, Annex B included - and its steps counted as Node's `Program.ts` emits them: for a
//! pattern compiled without captures, as a scrub rule's is, or with them, as a Grok pattern's
//! ([`linear_regexp_with_groups`]). Whether it is a regular expression, and what it matches, is
//! asked of a JavaScript `RegExp` of our own (`ou-js-regexp`).

use crate::js::trim as js_trim;
pub use ou_sandbox::js::regexp::JsRegExp;
use ou_sandbox::js::regexp::PatternError;
use std::collections::HashSet;
use std::sync::Arc;

/// The longest pattern compiled, in UTF-16 code units (`MAX_PATTERN_LENGTH`).
pub const MAX_PATTERN_LENGTH: usize = 20_000;

/// How deep groups may sit inside one another (`MAX_GROUP_NESTING`).
pub const MAX_GROUP_NESTING: usize = 256;

/// How many steps a pattern may compile to, its look-arounds included (`DEFAULT_MAX_STEPS`).
pub const DEFAULT_MAX_STEPS: u64 = 10_000;

/// How many look-arounds a pattern may hold, those that compile alike counted once
/// (`MAX_LOOKAROUNDS`).
pub const MAX_LOOKAROUNDS: usize = 32;

/// How deep repeats whose body can match nothing may sit inside one another
/// (`MAX_EMPTY_REPEAT_NESTING`).
pub const MAX_EMPTY_REPEAT_NESTING: usize = 8;

/// The flags a scrub rule's pattern is compiled with (`SCRUB_RULE_REGEX_FLAGS`).
const SCRUB_RULE_REGEX_FLAGS: &str = "g";

/// Texts holding the characters scrubbed values sit among, so a pattern that matches nothing
/// but a position somewhere in a record is caught as surely as one that matches empty text on
/// its own (`EMPTY_MATCH_PROBES`).
const EMPTY_MATCH_PROBES: [&str; 5] = [
    "",
    "a",
    "token=abc123; user@example.com",
    "key: value, x y z",
    "Aa1 -_.,:;=/\\@#$%&*+?!()[]{}<>'\"`|^~\t\n",
];

/// Why a valid JavaScript regular expression cannot run in linear time
/// (`PatternProblemReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternProblemReason {
    /// `\1` or `\k<name>`: the same text as that group matched.
    BackReference,
    /// More steps, length, nesting or look-arounds than a pattern may have.
    TooLarge,
    /// A group inside a look-ahead or a look-behind of a pattern whose groups are read.
    CaptureInsideLookaround,
}

/// What stops a pattern from being saved (`ScrubRuleCustomRegexCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatternCheck {
    /// No pattern, or only white space.
    Missing,
    /// Not a regular expression: why, in JavaScript's words.
    Invalid(String),
    /// A regular expression that cannot run in linear time.
    CannotRun(PatternProblemReason),
    /// It matches empty text, so it would match everywhere.
    MatchesEmptyText,
}

/// `describePatternProblemReason`: why a pattern cannot run, the rest of a sentence that
/// starts "This pattern ...".
pub fn describe_pattern_problem_reason(reason: PatternProblemReason) -> &'static str {
    match reason {
        PatternProblemReason::BackReference => "refers back to what an earlier group matched (\\1 or \\k<name>). Patterns are run in time that grows only in line with the text they read, which a back-reference cannot do. Write the pattern without it.",
        PatternProblemReason::TooLarge => "is too large to run. Shorten it, or repeat its parts fewer times.",
        PatternProblemReason::CaptureInsideLookaround => "captures a group inside a look-ahead or look-behind. Use a non-capturing group (?:...) there.",
    }
}

/// `checkScrubRuleCustomRegex`: what stops `pattern` from being saved, or none when ingest
/// and the scanner can match with it.
pub fn check_scrub_rule_custom_regex(pattern: Option<&str>) -> Option<PatternCheck> {
    let Some(pattern) = pattern.filter(|pattern| !js_trim(pattern).is_empty()) else {
        return Some(PatternCheck::Missing);
    };
    let regex = match linear_regexp(pattern, SCRUB_RULE_REGEX_FLAGS) {
        Ok(regex) => regex,
        Err(LinearRefusal::Syntax(reason)) => return Some(PatternCheck::Invalid(reason)),
        Err(LinearRefusal::Problem(reason)) => return Some(PatternCheck::CannotRun(reason)),
    };
    let matches_empty_text = EMPTY_MATCH_PROBES.iter().any(|probe| {
        regex
            .find_all(probe)
            .iter()
            .any(|found| found.byte_start == found.byte_end)
    });
    matches_empty_text.then_some(PatternCheck::MatchesEmptyText)
}

/// Why a pattern does not compile here (`getLinearRegExp`'s throw): not a regular
/// expression, or one the linear matcher refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinearRefusal {
    /// Not a regular expression: why, in JavaScript's words.
    Syntax(String),
    /// A regular expression that cannot run in linear time.
    Problem(PatternProblemReason),
}

/// `getLinearRegExp(pattern, flags)`: the pattern compiled to match as JavaScript does, once
/// the linear matcher would take it - or why it would not.
pub fn linear_regexp(pattern: &str, flags: &str) -> Result<Arc<JsRegExp>, LinearRefusal> {
    compile_within(pattern, flags, false, DEFAULT_MAX_STEPS)
}

/// `new LinearRegExp(pattern, "", { captures: true, maxSteps })`: a pattern whose groups are read
/// (`JsRegExp::first_match`). Each group and each repetition of one takes steps too, and a group
/// inside a look-ahead or a look-behind is refused.
pub fn linear_regexp_with_groups(
    pattern: &str,
    max_steps: u64,
) -> Result<Arc<JsRegExp>, LinearRefusal> {
    compile_within(pattern, "", true, max_steps)
}

/// How many steps `pattern` compiles to: about so many it looks at for each character it reads,
/// at most. One that is no regular expression has none.
pub fn steps_of(pattern: &str, reads_groups: bool) -> usize {
    let source: Vec<u16> = pattern.encode_utf16().collect();
    if source.len() > MAX_PATTERN_LENGTH {
        return 0;
    }
    let steps = compile(&source, reads_groups, u64::MAX).unwrap_or_default();
    usize::try_from(steps).unwrap_or(usize::MAX)
}

fn compile_within(
    pattern: &str,
    flags: &str,
    reads_groups: bool,
    max_steps: u64,
) -> Result<Arc<JsRegExp>, LinearRefusal> {
    let source: Vec<u16> = pattern.encode_utf16().collect();
    if source.len() > MAX_PATTERN_LENGTH {
        return Err(LinearRefusal::Problem(PatternProblemReason::TooLarge));
    }
    let compiled = JsRegExp::compile(&for_sandbox(pattern, &source), flags);
    match compile(&source, reads_groups, max_steps) {
        Err(Refusal::Syntax(message)) => return Err(LinearRefusal::Syntax(message.to_string())),
        Err(Refusal::Problem(PatternProblemReason::TooLarge)) => {
            return Err(LinearRefusal::Problem(PatternProblemReason::TooLarge));
        }
        Err(Refusal::Problem(reason)) => {
            return Err(match &compiled {
                Err(error) => LinearRefusal::Syntax(syntax_error_reason(error)),
                Ok(_) => LinearRefusal::Problem(reason),
            });
        }
        Ok(_) => {}
    }
    compiled.map_err(|error| LinearRefusal::Syntax(syntax_error_reason(&error)))
}

/// The pattern as the sandbox's `RegExp` reads it the way JavaScript does: in a pattern with
/// no named group, `\k` is the letter `k` (Annex B), which the sandbox would read as a
/// reference to a group's name.
fn for_sandbox<'a>(pattern: &'a str, source: &[u16]) -> std::borrow::Cow<'a, str> {
    let (_, has_named_groups) = scan_captures(source);
    if has_named_groups || !pattern.contains("\\k") {
        return std::borrow::Cow::Borrowed(pattern);
    }
    let mut read = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            read.push(c);
            continue;
        }
        match chars.next() {
            Some('k') => read.push('k'),
            Some(next) => {
                read.push('\\');
                read.push(next);
            }
            None => read.push('\\'),
        }
    }
    std::borrow::Cow::Owned(read)
}

/// `getRegexSyntaxErrorReason`: a `RegExp`'s refusal without its `Invalid regular expression:
/// /.../flags: ` opening.
fn syntax_error_reason(error: &PatternError) -> String {
    let message = match error {
        PatternError::Syntax(message) => message.clone(),
        PatternError::TooMuchWork => error.to_string(),
    };
    const OPENING: &str = "Invalid regular expression: /";
    let Some(rest) = message.strip_prefix(OPENING) else {
        return message;
    };
    // The longest opening that ends in "/flags: ", as Node's greedy pattern reads it.
    let reason = rest.match_indices('/').rev().find_map(|(slash, _)| {
        let after = &rest[slash + 1..];
        let flags = after
            .find(|c: char| !c.is_ascii_lowercase())
            .unwrap_or(after.len());
        after[flags..].strip_prefix(": ")
    });
    match reason.map(str::trim) {
        Some(reason) if !reason.is_empty() => reason.to_string(),
        _ => message.clone(),
    }
}

/// Why a pattern was refused while it was read or compiled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// Not a regular expression, in JavaScript's words.
    Syntax(&'static str),
    /// A regular expression that cannot run here.
    Problem(PatternProblemReason),
}

/// A part of a parsed pattern, as much of it as its steps need (Node's `SyntaxNode`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    /// Nothing: an empty alternative.
    Empty,
    /// What reads one code unit: a character, a class, `.`.
    Atom,
    /// `^`, `$`, `\b`, `\B`.
    Assertion,
    /// `(?=...)`, `(?!...)`, `(?<=...)`, `(?<!...)`: which one, its source, and its body.
    Lookaround {
        index: usize,
        behind: bool,
        negated: bool,
        source: Vec<u16>,
        body: Box<Node>,
    },
    /// A capturing group. One that captures nothing is its body.
    Group(Box<Node>),
    Sequence(Vec<Node>),
    Alternation(Vec<Node>),
    /// A quantified part; `max` none for no limit.
    Repeat {
        min: u64,
        max: Option<u64>,
        body: Box<Node>,
    },
}

const BACKSLASH: u16 = 0x5c;
const HYPHEN: u16 = 0x2d;

fn is_decimal_digit(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| (0x30..=0x39).contains(&unit))
}

fn is_octal_digit(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| (0x30..=0x37).contains(&unit))
}

fn is_ascii_letter(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| (0x41..=0x5a).contains(&unit) || (0x61..=0x7a).contains(&unit))
}

fn hex_value(unit: Option<u16>) -> Option<u32> {
    let unit = u32::from(unit?);
    match unit {
        0x30..=0x39 => Some(unit - 0x30),
        0x41..=0x46 => Some(unit - 0x41 + 10),
        0x61..=0x66 => Some(unit - 0x61 + 10),
        _ => None,
    }
}

/// `\d \D \s \S \w \W`: the escapes that stand for a set.
fn is_class_escape(unit: Option<u16>) -> bool {
    matches!(unit, Some(0x64 | 0x44 | 0x73 | 0x53 | 0x77 | 0x57))
}

/// The number decimal digits write, as JavaScript's `Number` reads them, saturating.
fn decimal(digits: &[u16]) -> u64 {
    digits.iter().fold(0u64, |value, digit| {
        value
            .saturating_mul(10)
            .saturating_add(u64::from(digit.saturating_sub(0x30)))
    })
}

/// How many capturing groups the whole pattern has, and whether any is named: both decide how
/// `\1` or `\k` reads (`Parser.scanCaptures`).
fn scan_captures(source: &[u16]) -> (u64, bool) {
    let (mut captures, mut named, mut in_class) = (0u64, false, false);
    let mut index = 0;
    while index < source.len() {
        let unit = source[index];
        if unit == BACKSLASH {
            index += 2;
            continue;
        }
        if in_class {
            if unit == 0x5d {
                in_class = false;
            }
            index += 1;
            continue;
        }
        if unit == 0x5b {
            in_class = true;
        } else if unit == 0x28 {
            if source.get(index + 1) != Some(&0x3f) {
                captures += 1;
            } else if source.get(index + 2) == Some(&0x3c)
                && !matches!(source.get(index + 3), Some(&0x3d | &0x21))
            {
                captures += 1;
                named = true;
            }
        }
        index += 1;
    }
    (captures, named)
}

/// Node's `Parser`, reading the parts of a pattern JavaScript accepted.
struct Parser<'a> {
    source: &'a [u16],
    position: usize,
    total_captures: u64,
    has_named_groups: bool,
    depth: usize,
    lookarounds: usize,
}

impl<'a> Parser<'a> {
    fn new(source: &'a [u16]) -> Self {
        let (total_captures, has_named_groups) = scan_captures(source);
        Self {
            source,
            position: 0,
            total_captures,
            has_named_groups,
            depth: 0,
            lookarounds: 0,
        }
    }

    fn peek_at(&self, offset: usize) -> Option<u16> {
        self.source.get(self.position + offset).copied()
    }

    fn peek(&self) -> Option<u16> {
        self.peek_at(0)
    }

    fn at_end(&self) -> bool {
        self.position >= self.source.len()
    }

    fn parse(mut self) -> Result<Node, Refusal> {
        let root = self.parse_disjunction()?;
        if !self.at_end() {
            // The only thing that stops a disjunction early is an unmatched ")".
            return Err(Refusal::Syntax("Unmatched ')'"));
        }
        Ok(root)
    }

    fn parse_disjunction(&mut self) -> Result<Node, Refusal> {
        let mut options = vec![self.parse_alternative()?];
        while self.peek() == Some(0x7c) {
            self.position += 1;
            options.push(self.parse_alternative()?);
        }
        Ok(if options.len() == 1 {
            options.swap_remove(0)
        } else {
            Node::Alternation(options)
        })
    }

    fn parse_alternative(&mut self) -> Result<Node, Refusal> {
        let mut items = Vec::new();
        while !self.at_end() && !matches!(self.peek(), Some(0x7c | 0x29)) {
            items.push(self.parse_term()?);
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.swap_remove(0),
            _ => Node::Sequence(items),
        })
    }

    fn parse_term(&mut self) -> Result<Node, Refusal> {
        let mut quantifiable = true;
        let atom = match self.peek() {
            Some(0x5e | 0x24) => {
                self.position += 1;
                quantifiable = false;
                Node::Assertion
            }
            Some(BACKSLASH) if matches!(self.peek_at(1), Some(0x62 | 0x42)) => {
                self.position += 2;
                quantifiable = false;
                Node::Assertion
            }
            Some(BACKSLASH) => self.parse_atom_escape()?,
            Some(0x28) => {
                let (node, group_quantifiable) = self.parse_group()?;
                quantifiable = group_quantifiable;
                node
            }
            Some(0x5b) => {
                self.parse_class()?;
                Node::Atom
            }
            Some(0x2a | 0x2b | 0x3f) => return Err(Refusal::Syntax("Nothing to repeat")),
            Some(0x7b) => {
                if self.read_braced_quantifier(false)?.is_some() {
                    return Err(Refusal::Syntax("Nothing to repeat"));
                }
                self.position += 1;
                Node::Atom
            }
            _ => {
                self.position += 1;
                Node::Atom
            }
        };
        let Some((min, max)) = self.parse_quantifier()? else {
            return Ok(atom);
        };
        if !quantifiable {
            return Err(Refusal::Syntax("Nothing to repeat"));
        }
        Ok(Node::Repeat {
            min,
            max,
            body: Box::new(atom),
        })
    }

    fn parse_quantifier(&mut self) -> Result<Option<(u64, Option<u64>)>, Refusal> {
        let quantifier = match self.peek() {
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
            Some(0x7b) => match self.read_braced_quantifier(true)? {
                Some(braced) => braced,
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        // Lazy: which match wins, not how many steps.
        if self.peek() == Some(0x3f) {
            self.position += 1;
        }
        Ok(Some(quantifier))
    }

    /// `{n}`, `{n,}` or `{n,m}` here, or none when what follows the `{` is not one - it is
    /// then a plain `{`. Moves past it only when `consume` is set.
    fn read_braced_quantifier(
        &mut self,
        consume: bool,
    ) -> Result<Option<(u64, Option<u64>)>, Refusal> {
        let digits_from = |index: usize| {
            let mut end = index;
            while is_decimal_digit(self.source.get(end).copied()) {
                end += 1;
            }
            end
        };
        let min_start = self.position + 1;
        let mut index = digits_from(min_start);
        if index == min_start {
            return Ok(None);
        }
        let min = decimal(&self.source[min_start..index]);
        let mut max = Some(min);
        if self.source.get(index) == Some(&0x2c) {
            index += 1;
            let max_start = index;
            index = digits_from(max_start);
            max = (index != max_start).then(|| decimal(&self.source[max_start..index]));
        }
        if self.source.get(index) != Some(&0x7d) {
            return Ok(None);
        }
        if max.is_some_and(|max| max < min) {
            return Err(Refusal::Syntax("numbers out of order in {} quantifier"));
        }
        if consume {
            self.position = index + 1;
        }
        Ok(Some((min, max)))
    }

    fn parse_group(&mut self) -> Result<(Node, bool), Refusal> {
        if self.depth >= MAX_GROUP_NESTING {
            return Err(Refusal::Problem(PatternProblemReason::TooLarge));
        }
        self.depth += 1;
        let group = self.parse_group_body();
        self.depth -= 1;
        group
    }

    fn parse_group_body(&mut self) -> Result<(Node, bool), Refusal> {
        if self.peek_at(1) != Some(0x3f) {
            // ( ... ): a capturing group.
            self.position += 1;
            return Ok((self.parse_capture()?, true));
        }
        match self.peek_at(2) {
            Some(0x3a) => {
                // (?: ... )
                self.position += 3;
                let body = self.parse_disjunction()?;
                self.expect_close()?;
                Ok((body, true))
            }
            Some(0x3d | 0x21) => {
                // (?= ... ) or (?! ... ): Annex B lets a pattern repeat these.
                let start = self.position + 3;
                self.position = start;
                Ok((self.parse_lookaround(false, start)?, true))
            }
            Some(0x3c) if matches!(self.peek_at(3), Some(0x3d | 0x21)) => {
                // (?<= ... ) or (?<! ... )
                let start = self.position + 4;
                self.position = start;
                Ok((self.parse_lookaround(true, start)?, false))
            }
            Some(0x3c) => {
                // (?<name> ... )
                let name_start = self.position + 3;
                let Some(offset) = self.source[name_start.min(self.source.len())..]
                    .iter()
                    .position(|unit| *unit == 0x3e)
                else {
                    return Err(Refusal::Syntax("Invalid capture group name"));
                };
                self.position = name_start + offset + 1;
                Ok((self.parse_capture()?, true))
            }
            _ => Ok((self.parse_modifier_group()?, true)),
        }
    }

    fn parse_lookaround(&mut self, behind: bool, start: usize) -> Result<Node, Refusal> {
        // The look-around's body starts after its `=` or `!`.
        let negated = self.source.get(start.saturating_sub(1)) == Some(&0x21);
        let body = self.parse_disjunction()?;
        let source = self.source[start..self.position].to_vec();
        self.expect_close()?;
        let index = self.lookarounds;
        self.lookarounds += 1;
        Ok(Node::Lookaround {
            index,
            behind,
            negated,
            source,
            body: Box::new(body),
        })
    }

    fn parse_capture(&mut self) -> Result<Node, Refusal> {
        let body = self.parse_disjunction()?;
        self.expect_close()?;
        Ok(Node::Group(Box::new(body)))
    }

    /// `(?ims-ims: ... )`: ECMAScript 2025 turns `i`, `m` or `s` on or off inside.
    fn parse_modifier_group(&mut self) -> Result<Node, Refusal> {
        let mut index = self.position + 2;
        let (mut added, mut removed) = (Vec::new(), Vec::new());
        let mut saw_hyphen = false;
        loop {
            match self.source.get(index).copied() {
                Some(0x3a) => break,
                Some(HYPHEN) if !saw_hyphen => saw_hyphen = true,
                Some(flag @ (0x69 | 0x6d | 0x73))
                    if !added.contains(&flag) && !removed.contains(&flag) =>
                {
                    if saw_hyphen {
                        removed.push(flag);
                    } else {
                        added.push(flag);
                    }
                }
                _ => return Err(Refusal::Syntax("Invalid group")),
            }
            index += 1;
        }
        if added.is_empty() && removed.is_empty() {
            return Err(Refusal::Syntax("Invalid group"));
        }
        self.position = index + 1;
        let body = self.parse_disjunction()?;
        self.expect_close()?;
        Ok(body)
    }

    fn expect_close(&mut self) -> Result<(), Refusal> {
        if self.peek() != Some(0x29) {
            return Err(Refusal::Syntax("Unterminated group"));
        }
        self.position += 1;
        Ok(())
    }

    /// At a backslash outside a class, not followed by `b` or `B`.
    fn parse_atom_escape(&mut self) -> Result<Node, Refusal> {
        self.position += 1;
        let Some(unit) = self.peek() else {
            return Err(Refusal::Syntax("\\ at end of pattern"));
        };
        if is_class_escape(Some(unit)) {
            self.position += 1;
            return Ok(Node::Atom);
        }
        if (0x31..=0x39).contains(&unit) {
            // \1 .. \9...: a back-reference when the pattern has that many groups.
            let mut end = self.position;
            while is_decimal_digit(self.source.get(end).copied()) {
                end += 1;
            }
            if decimal(&self.source[self.position..end]) <= self.total_captures {
                return Err(Refusal::Problem(PatternProblemReason::BackReference));
            }
        }
        if unit == 0x6b && self.has_named_groups {
            // \k<name>
            return Err(Refusal::Problem(PatternProblemReason::BackReference));
        }
        if unit == 0x63 && !is_ascii_letter(self.peek_at(1)) {
            // \c without a letter after it: a backslash, and the "c" read on its own after it.
            return Ok(Node::Atom);
        }
        self.read_character_escape(false);
        Ok(Node::Atom)
    }

    /// The code unit an escape stands for, the position on the code unit after the
    /// backslash. Moves past the escape.
    fn read_character_escape(&mut self, in_class: bool) -> u32 {
        let Some(unit) = self.peek() else {
            return 0;
        };
        match unit {
            0x66 | 0x6e | 0x72 | 0x74 | 0x76 => {
                self.position += 1;
                match unit {
                    0x66 => 0x0c,
                    0x6e => 0x0a,
                    0x72 => 0x0d,
                    0x74 => 0x09,
                    _ => 0x0b,
                }
            }
            0x63 => {
                // \cX
                let letter = self.peek_at(1).map_or(0, u32::from);
                self.position += 2;
                letter % 32
            }
            0x78 => match (hex_value(self.peek_at(1)), hex_value(self.peek_at(2))) {
                (Some(high), Some(low)) => {
                    self.position += 3;
                    high * 16 + low
                }
                _ => {
                    self.position += 1;
                    u32::from(unit)
                }
            },
            0x75 => {
                let mut value = 0;
                for digit in 1..=4 {
                    let Some(hex) = hex_value(self.peek_at(digit)) else {
                        self.position += 1;
                        return u32::from(unit);
                    };
                    value = value * 16 + hex;
                }
                self.position += 5;
                value
            }
            0x30..=0x37 => self.read_legacy_octal(),
            _ => {
                // An identity escape: \8, \9, \., \/, \a, \- ... stand for themselves.
                self.position += 1;
                if in_class && unit == 0x62 {
                    0x08
                } else {
                    u32::from(unit)
                }
            }
        }
    }

    /// `\0` to `\377`: up to three octal digits while the value stays within 255.
    fn read_legacy_octal(&mut self) -> u32 {
        let first = self.peek().map_or(0, |unit| u32::from(unit) - 0x30);
        self.position += 1;
        if !is_octal_digit(self.peek()) {
            return first;
        }
        let second = self.peek().map_or(0, |unit| u32::from(unit) - 0x30);
        if first <= 3 && is_octal_digit(self.peek_at(1)) {
            let third = self.peek_at(1).map_or(0, |unit| u32::from(unit) - 0x30);
            self.position += 2;
            return first * 64 + second * 8 + third;
        }
        self.position += 1;
        first * 8 + second
    }

    fn parse_class(&mut self) -> Result<(), Refusal> {
        self.position += 1;
        if self.peek() == Some(0x5e) {
            self.position += 1;
        }
        loop {
            match self.peek() {
                None => return Err(Refusal::Syntax("Unterminated character class")),
                Some(0x5d) => {
                    self.position += 1;
                    return Ok(());
                }
                Some(_) => {}
            }
            let first = self.parse_class_atom()?;
            if self.peek() == Some(HYPHEN)
                && self.position + 1 < self.source.len()
                && self.peek_at(1) != Some(0x5d)
            {
                self.position += 1;
                let second = self.parse_class_atom()?;
                if let (Some(first), Some(second)) = (first, second) {
                    if first > second {
                        return Err(Refusal::Syntax("Range out of order in character class"));
                    }
                }
            }
        }
    }

    /// One code unit of a class, or none for a set such as `\d`.
    fn parse_class_atom(&mut self) -> Result<Option<u32>, Refusal> {
        let Some(unit) = self.peek() else {
            return Err(Refusal::Syntax("Unterminated character class"));
        };
        self.position += 1;
        if unit != BACKSLASH {
            return Ok(Some(u32::from(unit)));
        }
        let Some(escaped) = self.peek() else {
            return Err(Refusal::Syntax("\\ at end of pattern"));
        };
        if is_class_escape(Some(escaped)) {
            self.position += 1;
            return Ok(None);
        }
        if escaped == 0x63 {
            let after = self.peek_at(1);
            if !is_ascii_letter(after) && !is_decimal_digit(after) && after != Some(0x5f) {
                // [\c] or [\c-]: a backslash; the "c" is read on its own.
                return Ok(Some(u32::from(BACKSLASH)));
            }
        }
        if escaped == 0x6b && self.has_named_groups {
            return Err(Refusal::Syntax("Invalid escape"));
        }
        Ok(Some(self.read_character_escape(true)))
    }
}

/// Whether a part can match empty text (`Compiler.isNullable`).
fn is_nullable(node: &Node) -> bool {
    match node {
        Node::Atom => false,
        Node::Group(body) => is_nullable(body),
        Node::Repeat { min, body, .. } => *min == 0 || is_nullable(body),
        Node::Alternation(options) => options.iter().any(is_nullable),
        Node::Sequence(items) => items.iter().all(is_nullable),
        Node::Empty | Node::Assertion | Node::Lookaround { .. } => true,
    }
}

/// Whether a part holds a capturing group (`hasCapture`).
fn has_group(node: &Node) -> bool {
    match node {
        Node::Empty | Node::Atom | Node::Assertion => false,
        Node::Group(_) => true,
        Node::Lookaround { body, .. } | Node::Repeat { body, .. } => has_group(body),
        Node::Sequence(nodes) | Node::Alternation(nodes) => nodes.iter().any(has_group),
    }
}

/// Node's `Compiler`, counting the steps it emits.
#[derive(Default)]
struct Compiler {
    /// Whether what the pattern's groups captured is read: then the main program saves it.
    reads_groups: bool,
    /// The look-arounds compiled, each once, by part.
    compiled: HashSet<usize>,
    /// The look-arounds that compile to distinct steps, by kind and source.
    distinct_lookarounds: HashSet<(bool, Vec<u16>)>,
    /// The steps of the look-arounds compiled while the main program was, on its budget.
    lookaround_steps: u64,
}

impl Compiler {
    /// The steps `node` emits into the program being built; `checks_progress` for the main
    /// program, `scopes` the empty-matching repeats it sits in there.
    fn emit(&mut self, node: &Node, checks_progress: bool, scopes: usize) -> Result<u64, Refusal> {
        let saves = checks_progress && self.reads_groups;
        Ok(match node {
            Node::Empty => 0,
            Node::Atom | Node::Assertion => 1,
            Node::Lookaround {
                index,
                behind,
                negated,
                source,
                body,
            } => {
                if self.reads_groups && !negated && has_group(body) {
                    return Err(Refusal::Problem(
                        PatternProblemReason::CaptureInsideLookaround,
                    ));
                }
                self.compile_lookaround(*index, *behind, source, body)?;
                1
            }
            // Where the group starts and where it ends.
            Node::Group(body) => self
                .emit(body, checks_progress, scopes)?
                .saturating_add(if saves { 2 } else { 0 }),
            Node::Sequence(items) => {
                let mut steps = 0u64;
                for item in items {
                    steps = steps.saturating_add(self.emit(item, checks_progress, scopes)?);
                }
                steps
            }
            Node::Alternation(options) => {
                let mut steps = 0u64;
                for option in options {
                    steps = steps.saturating_add(self.emit(option, checks_progress, scopes)?);
                }
                // A split and a jump before every option but the last.
                let joins = u64::try_from(options.len().saturating_sub(1)).unwrap_or(u64::MAX);
                steps.saturating_add(joins.saturating_mul(2))
            }
            Node::Repeat { min, max, body } => {
                let optional = max.map_or(1, |max| max.saturating_sub(*min));
                if *min == 0 && optional == 0 {
                    return Ok(0);
                }
                // A repetition past the minimum that may match nothing remembers where it
                // started and checks it moved on: two steps more, in a scope of its own.
                let register = optional > 0 && checks_progress && is_nullable(body);
                if register && scopes >= MAX_EMPTY_REPEAT_NESTING {
                    return Err(Refusal::Problem(PatternProblemReason::TooLarge));
                }
                // Each repetition forgets what the groups in it captured.
                let forgets = u64::from(saves && has_group(body));
                // Every copy has the same steps, so they are counted once. Counted again for
                // each kind of copy, groups in groups take twice as long with every level.
                let copy = self
                    .emit(body, checks_progress, scopes + usize::from(register))?
                    .saturating_add(forgets);
                // A body with no steps, such as (?:): its copies are no-ops.
                let required = copy.saturating_mul(*min);
                if optional == 0 {
                    return Ok(required);
                }
                let checked = copy.saturating_add(if register { 2 } else { 0 });
                // Each optional copy is a split and the body; one with no limit, a split, the
                // body and a jump back.
                let repeated = optional.saturating_mul(checked.saturating_add(1));
                let jump = u64::from(max.is_none());
                required.saturating_add(repeated).saturating_add(jump)
            }
        })
    }

    /// `compileLookaround`: a look-around's own program - its body, read without the progress
    /// checks, and a match - compiled once, on the budget of the program that first reads it.
    fn compile_lookaround(
        &mut self,
        index: usize,
        behind: bool,
        source: &[u16],
        body: &Node,
    ) -> Result<(), Refusal> {
        if self.compiled.contains(&index) {
            return Ok(());
        }
        let steps = self.emit(body, false, 0)?.saturating_add(1);
        self.lookaround_steps = self.lookaround_steps.saturating_add(steps);
        let key = (behind, source.to_vec());
        if !self.distinct_lookarounds.contains(&key) {
            if self.distinct_lookarounds.len() >= MAX_LOOKAROUNDS {
                return Err(Refusal::Problem(PatternProblemReason::TooLarge));
            }
            self.distinct_lookarounds.insert(key);
        }
        self.compiled.insert(index);
        Ok(())
    }
}

/// `compilePattern`, as far as what it refuses: the pattern read, and its main program - two
/// saves, the pattern, a match, and the look-arounds it reads - and its copy read backwards -
/// the pattern and a match - each held to `max_steps`. How many the larger one has.
fn compile(source: &[u16], reads_groups: bool, max_steps: u64) -> Result<u64, Refusal> {
    let root = Parser::new(source).parse()?;
    let mut compiler = Compiler {
        reads_groups,
        ..Compiler::default()
    };
    let main = compiler
        .emit(&root, true, 0)?
        .saturating_add(3)
        .saturating_add(compiler.lookaround_steps);
    let reversed = compiler.emit(&root, false, 0)?.saturating_add(1);
    if main > max_steps || reversed > max_steps {
        return Err(Refusal::Problem(PatternProblemReason::TooLarge));
    }
    Ok(main.max(reversed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(pattern: &str) -> Option<PatternCheck> {
        check_scrub_rule_custom_regex(Some(pattern))
    }

    #[test]
    fn a_pattern_ingest_can_match_with_passes() {
        for pattern in [
            "EMP-\\d{6}",
            "(?:POL|CLM)[- ]?\\d{4,8}",
            "\\bACME-[A-Z]{3}\\b",
            "(?<=id=)[a-f0-9]{8}",
            "[\\w.+-]+@[\\w-]+\\.[\\w.]+",
            "a{2,3",
            "x]y}",
            "\\1",
            "(a)\\2",
            "\\k<x>",
            "[\\c]",
            ".{1,4990}",
        ] {
            assert_eq!(check(pattern), None, "{pattern}");
        }
    }

    #[test]
    fn a_pattern_of_groups_in_groups_is_read_on_a_servers_stack() -> std::io::Result<()> {
        for (open, close) in [("(", ")"), ("(?:b|", ")"), ("(?=", ")"), ("(?:", ")+")] {
            for levels in [120, 256, 6_000] {
                let pattern = format!("{}a{}", open.repeat(levels), close.repeat(levels));
                let read = ou_testkit::on_a_server_thread(move || check(&pattern))?;
                assert_ne!(read, Some(PatternCheck::Missing), "{open}: {levels}");
            }
        }
        Ok(())
    }

    #[test]
    fn no_pattern_is_missing() {
        assert_eq!(
            check_scrub_rule_custom_regex(None),
            Some(PatternCheck::Missing)
        );
        assert_eq!(check(""), Some(PatternCheck::Missing));
        assert_eq!(check(" \t "), Some(PatternCheck::Missing));
    }

    #[test]
    fn what_is_not_a_regular_expression_is_refused_in_javascripts_words() {
        for (pattern, reason) in [
            ("(", "Unterminated group"),
            ("a)", "Unmatched ')'"),
            ("*a", "Nothing to repeat"),
            ("[a", "Unterminated character class"),
            ("[z-a]", "Range out of order in character class"),
            ("a{3,1}", "numbers out of order in {} quantifier"),
        ] {
            assert_eq!(
                check(pattern),
                Some(PatternCheck::Invalid(reason.to_string())),
                "{pattern}"
            );
        }
    }

    #[test]
    fn a_modifier_group_is_a_pattern_as_node_reads_it() {
        // ECMAScript 2025's `(?ims-ims:...)`, which V8 takes: Data Security's detectors that
        // fold case are written so in the patterns "Scrub it" makes.
        for pattern in ["(?i:abc)", "a(?-i:b)c", "(?is:a.b)", "(?<=(?i:id=))[0-9]+"] {
            assert_eq!(check(pattern), None, "{pattern}");
        }
        for pattern in ["(?ii:a)", "(?-:a)", "(?x:a)"] {
            assert!(
                matches!(check(pattern), Some(PatternCheck::Invalid(_))),
                "{pattern}"
            );
        }
    }

    #[test]
    fn a_back_reference_cannot_run_in_linear_time() {
        for pattern in ["(a)\\1", "(?<word>\\w+) \\k<word>", "(a)(b)\\2"] {
            assert_eq!(
                check(pattern),
                Some(PatternCheck::CannotRun(PatternProblemReason::BackReference)),
                "{pattern}"
            );
        }
    }

    /// `levels` groups in one another, each repeated.
    fn repeated(levels: usize, open: &str, close: &str) -> String {
        format!("{}a{}", open.repeat(levels), close.repeat(levels))
    }

    #[test]
    fn repeats_in_repeats_are_counted_at_once() {
        for (open, close) in [
            ("(?:", ")+"),
            ("(", "){1,}"),
            ("(?:b|", ")+"),
            ("(?:", "?)+"),
            ("(?:", "){2,3}"),
        ] {
            for levels in [40, MAX_GROUP_NESTING] {
                let pattern = repeated(levels, open, close);
                let (said, heard) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let read = linear_regexp_with_groups(&pattern, DEFAULT_MAX_STEPS);
                    said.send((check(&pattern), read.err()))
                });
                let too_large = PatternProblemReason::TooLarge;
                assert_eq!(
                    heard.recv_timeout(std::time::Duration::from_secs(60)),
                    Ok((
                        Some(PatternCheck::CannotRun(too_large)),
                        Some(LinearRefusal::Problem(too_large))
                    )),
                    "{levels} levels of {open}{close}"
                );
            }
        }
    }

    #[test]
    fn repeats_in_repeats_take_the_steps_node_counts() {
        // Each level is the body twice, a split and a jump: eleven levels are 6,142 steps, twelve
        // are 12,286.
        assert_eq!(check(&repeated(11, "(?:", ")+")), None);
        assert_eq!(
            check(&repeated(12, "(?:", ")+")),
            Some(PatternCheck::CannotRun(PatternProblemReason::TooLarge))
        );
        // Where the groups are read, each copy takes three more: ten levels are 9,211.
        for (max_steps, fits) in [(9_211, true), (9_210, false)] {
            let read = linear_regexp_with_groups(&repeated(10, "(", ")+"), max_steps);
            assert_eq!(read.is_ok(), fits, "{max_steps} steps");
        }
        // Those that can match nothing are two steps more, and nest eight deep.
        for (levels, fits) in [(8, true), (9, false)] {
            let read = linear_regexp(&repeated(levels, "(?:", "?)+"), "");
            assert_eq!(read.is_ok(), fits, "{levels} levels");
        }
    }

    #[test]
    fn a_pattern_too_large_to_run_is_refused() {
        let nested = format!("{}a{}", "(".repeat(257), ")".repeat(257));
        let empty_repeats = format!("{}a?{}", "(?:".repeat(9), ")*".repeat(9));
        let lookarounds: String = (0..33).map(|i| format!("(?=x{i})")).collect();
        for pattern in [
            "a".repeat(MAX_PATTERN_LENGTH + 1),
            ".{0,5000}".to_string(),
            "(?:ab){6000}".to_string(),
            "(?:){0,5000}".to_string(),
            nested,
            empty_repeats,
            format!("{lookarounds}y"),
        ] {
            assert_eq!(
                check(&pattern),
                Some(PatternCheck::CannotRun(PatternProblemReason::TooLarge)),
                "{}",
                &pattern[..pattern.len().min(60)]
            );
        }
        // Repeated look-arounds that compile alike count once.
        let alike: String = (0..40).map(|_| "(?<![0-9])\\d".to_string()).collect();
        assert_eq!(check(&alike), None);
    }

    #[test]
    fn a_pattern_that_matches_empty_text_is_refused() {
        for pattern in ["\\d*", "\\b", "(?=@)", "(?<=:)\\s*", "x*(?=y)", "a|", "^"] {
            assert_eq!(
                check(pattern),
                Some(PatternCheck::MatchesEmptyText),
                "{pattern}"
            );
        }
    }

    #[test]
    fn a_reason_is_read_without_its_opening() {
        let reason =
            |message: &str| syntax_error_reason(&PatternError::Syntax(message.to_string()));
        assert_eq!(
            reason("Invalid regular expression: /(/g: Unterminated group"),
            "Unterminated group"
        );
        assert_eq!(
            reason("Invalid regular expression: /a/b/: Nothing to repeat"),
            "Nothing to repeat"
        );
        assert_eq!(reason("Something else"), "Something else");
    }

    #[test]
    fn a_pattern_whose_groups_are_read_takes_steps_for_them() {
        let refusal =
            |pattern: &str, max_steps: u64| linear_regexp_with_groups(pattern, max_steps).err();
        // Two steps for the whole match and one for its end, and for each group two.
        assert_eq!(refusal("a", 4), None);
        assert_eq!(
            refusal("(a)", 5),
            Some(LinearRefusal::Problem(PatternProblemReason::TooLarge))
        );
        assert_eq!(refusal("(a)", 6), None);
        // Each repetition forgets it: a step more.
        assert_eq!(
            refusal("(a){3}", 14),
            Some(LinearRefusal::Problem(PatternProblemReason::TooLarge))
        );
        assert_eq!(refusal("(a){3}", 15), None);
        for (pattern, steps) in [("a", 4), ("(a)", 6), ("(a){3}", 15), ("(a", 0)] {
            assert_eq!(steps_of(pattern, true), steps, "{pattern}");
        }
        for pattern in ["(?=(a))a", "(?<=(?:x(y)))a", "(?:b|(?=c(d)?))"] {
            assert_eq!(
                refusal(pattern, 100),
                Some(LinearRefusal::Problem(
                    PatternProblemReason::CaptureInsideLookaround
                )),
                "{pattern}"
            );
            // Where nobody reads the groups there is no harm in it.
            assert!(linear_regexp(pattern, "").is_ok(), "{pattern}");
        }
        // Nothing is ever captured where nothing may match.
        assert_eq!(refusal("a(?!(b))", 100), None);
    }

    #[test]
    fn each_reason_reads_as_the_rest_of_a_sentence() {
        assert!(
            describe_pattern_problem_reason(PatternProblemReason::BackReference)
                .starts_with("refers back to what an earlier group matched (\\1 or \\k<name>).")
        );
        assert_eq!(
            describe_pattern_problem_reason(PatternProblemReason::TooLarge),
            "is too large to run. Shorten it, or repeat its parts fewer times."
        );
    }

    #[test]
    fn escapes_character_classes_octal_hex_unicode_and_syntax_errors_cover_parser_branches() {
        // Control, hex, unicode, backspace, octal escapes inside character classes & atoms
        for valid in [
            r"[\f\n\r\t\v\b]",
            r"[\cA\cZ]",
            r"[\x41-\x5a\x61-\x7a\xZZ]",
            r"[\u0041-\u005A\u0061-\u007a\uZZZZ]",
            r"[\0\12\377\47]",
            r"\x41\u0042\cC\f\n\r\t\v",
            r"(a|b)?c+",
            r"((?:a)?|b)x",
            r"\/foo\/bar",
        ] {
            let _ = check(valid);
        }
        // Syntax error paths: trailing backslash, nothing to repeat, invalid group name,
        // unterminated class, invalid \k with named groups, dangling \ inside class
        for bad in [
            "*abc",
            "a**",
            "(?<>a)",
            "(?<a",
            "abc\\",
            "[abc",
            "[abc\\",
            "(?<ok>a)[\\k]",
            "(?<ok>a)\\k<missing>",
            "(?<ok>a)\\k<ok>",
        ] {
            assert!(check(bad).is_some(), "expected refusal for {bad}");
        }
        assert!(hex_value(Some(b'9' as u16)) == Some(9));
        assert!(hex_value(Some(b'F' as u16)) == Some(15));
        assert!(hex_value(Some(b'a' as u16)) == Some(10));
        assert!(hex_value(Some(b'g' as u16)).is_none());
        assert!(hex_value(None).is_none());
        assert!(!syntax_error_reason(&PatternError::TooMuchWork).is_empty());
    }
}
