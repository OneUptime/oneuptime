//! Reads the patterns of ECMAScript's regular expressions, for every engine that runs them.
//!
//! What `regex-automata` runs (`automaton`), what `linear` does and what
//! `tries` tries one way after the other is made of what the parser here read. What a class
//! matches is worked out while it is read (`class`). It knows:
//! - Positive and negative lookahead (`(?=...)`, `(?!...)`)
//! - Positive and negative lookbehind (`(?<=...)`, `(?<!...)`)
//! - Numbered backreferences (`\1`) and named backreferences (`\k<name>`), and what they are
//!   without such a group: an octal escape, and the text itself
//! - Large bounded quantifiers (`\w{1,255}`, `a{1,10000}`) in O(1) compiled memory
//! - ECMAScript LineTerminators (`\n`, `\r`, `\u2028`, `\u2029`) for `.`, `^`, `$` with `/m` & `/s`
//! - ASCII `\w`, `\W`, `\d`, `\D`, `\b`, `\B` and identity escapes in non-unicode mode
//! - ECMAScript 2025 modifier groups (`(?i:...)`, `(?-i:...)`, `(?ims-ims:...)`), which turn the
//!   `i`, `m` and `s` flags on or off inside the group alone
//! - Unicode properties (`\p{L}`, `\P{Script=Han}`) with the `u` or the `v` flag, and the letter
//!   `p` without

use crate::automaton::{expression_of, Automaton};
use crate::case::CaseMatching;
use crate::class::{
    class_escape, property_in_braces, CharacterClass, ClassPart, ClassParts, PropertyFlags,
};
use crate::linear::{self, LinearReader, LinearRegex};
use crate::tries::Tries;
use crate::visits::Visits;
use crate::walk::Walker;
use crate::MatchGroups;
use crate::PatternError;
use regex_automata::nfa::thompson::WhichCaptures;
use regex_syntax::hir::ClassUnicode;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// Maximum parser recursion depth for nested regex groups.
const MAX_PARSE_DEPTH: usize = 128;

type ParsedPattern = (Node, usize, Vec<(String, usize)>);
#[derive(Debug)]
pub(crate) struct BacktrackRegex {
    root: Node,
    pub(crate) group_count: usize,
    pub(crate) named_groups: Vec<(String, usize)>,
    pub(crate) ignore_case: bool,
    pub(crate) multiline: bool,
    pub(crate) dot_all: bool,
    pub(crate) unicode: bool,
    linear: OnceLock<Option<LinearRegex>>,
    tries: OnceLock<Tries>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Node {
    Empty,
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Literal(char),
    Dot,
    CharClass(Arc<CharacterClass>),
    Anchor(AnchorKind),
    Group {
        index: Option<usize>,
        body: Box<Node>,
    },
    Repeat {
        body: Box<Node>,
        min: usize,
        max: Option<usize>,
        greedy: bool,
        capture_start: usize,
        capture_end: usize,
    },
    Lookaround {
        positive: bool,
        behind: bool,
        body: Box<Node>,
    },
    Backref(usize),
    /// A modifier group (`(?ims-ims:...)`): its body read with these flags.
    Modified {
        flags: Flags,
        body: Box<Node>,
    },
}

/// The flags a part of a pattern is read with: the expression's own, or a modifier group's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Flags {
    pub(crate) ignore_case: bool,
    pub(crate) multiline: bool,
    pub(crate) dot_all: bool,
}

impl Flags {
    /// Those among `flags`, as `RegExp.prototype.flags` writes them.
    fn of(flags: &str) -> Self {
        Self {
            ignore_case: flags.contains('i'),
            multiline: flags.contains('m'),
            dot_all: flags.contains('s'),
        }
    }
}

/// Whether an expression with these flags is read by code points: with `u`, or with `v`.
fn is_unicode(flags: &str) -> bool {
    flags.contains(['u', 'v'])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnchorKind {
    Start,
    End,
    WordBoundary,
    NonWordBoundary,
}

/// The characters that end a line.
pub(crate) const LINE_TERMINATORS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

pub(crate) fn is_line_terminator(ch: char) -> bool {
    LINE_TERMINATORS.contains(&ch)
}

pub(crate) fn is_ascii_word(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

impl Node {
    /// Whether a part of the pattern that reads one character reads `ch`, with these flags and
    /// with the `u` flag or without it.
    pub(crate) fn reads(&self, ch: char, flags: Flags, unicode: bool) -> bool {
        let case = CaseMatching::of(flags.ignore_case, unicode);
        match self {
            Node::Literal(expected) => case.matches(*expected, ch),
            Node::Dot => flags.dot_all || !is_line_terminator(ch),
            Node::CharClass(class) => class.has(ch),
            _ => false,
        }
    }
}

struct Parser<'a> {
    src: &'a str,
    /// The expression's flags, as `RegExp.prototype.flags` writes them.
    source_flags: &'a str,
    chars: Vec<(usize, char)>,
    pos: usize,
    /// Whether it is read by code points: it has the `u` or the `v` flag.
    unicode: bool,
    /// The flags the part of the pattern being read is read with.
    flags: Flags,
    group_count: usize,
    named_groups: Vec<(String, usize)>,
    named_lookup: HashMap<String, usize>,
    /// How many groups the whole pattern has.
    all_groups: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str, source_flags: &'a str) -> Self {
        let chars: Vec<(usize, char)> = src.char_indices().collect();
        Self {
            src,
            source_flags,
            chars,
            pos: 0,
            unicode: is_unicode(source_flags),
            flags: Flags::of(source_flags),
            group_count: 0,
            named_groups: Vec::new(),
            named_lookup: HashMap::new(),
            all_groups: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).map(|(_, c)| *c)
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).map(|(_, c)| *c)
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn syntax_err(&self, msg: &str) -> PatternError {
        PatternError::Syntax(format!(
            "Invalid regular expression: /{}/{}: {msg}",
            self.src, self.source_flags
        ))
    }

    fn parse_all(mut self) -> Result<ParsedPattern, PatternError> {
        // Pre-scan capturing group names & count so forward/named backrefs resolve accurately.
        self.prescan_groups()?;
        self.all_groups = self.group_count;
        self.group_count = 0;
        self.pos = 0;
        let root = self.parse_alternation()?;
        if self.pos < self.chars.len() {
            return Err(self.syntax_err("Unmatched ')'"));
        }
        let final_groups = self.group_count.max(self.all_groups);
        Ok((root, final_groups, self.named_groups))
    }

    fn prescan_groups(&mut self) -> Result<(), PatternError> {
        let mut i = 0usize;
        let mut in_class = false;
        while i < self.chars.len() {
            let ch = self.chars[i].1;
            if ch == '\\' {
                i += 2;
                continue;
            }
            if in_class {
                if ch == ']' {
                    in_class = false;
                }
                i += 1;
                continue;
            }
            if ch == '[' {
                in_class = true;
                i += 1;
                continue;
            }
            if ch == '(' {
                if self.chars.get(i + 1).map(|(_, c)| *c) == Some('?') {
                    if self.chars.get(i + 2).map(|(_, c)| *c) == Some('<')
                        && !matches!(self.chars.get(i + 3).map(|(_, c)| *c), Some('=' | '!'))
                    {
                        self.group_count += 1;
                        let idx = self.group_count;
                        let mut j = i + 3;
                        let mut name = String::new();
                        while j < self.chars.len() && self.chars[j].1 != '>' {
                            name.push(self.chars[j].1);
                            j += 1;
                        }
                        if j >= self.chars.len() || name.is_empty() {
                            return Err(self.syntax_err("Invalid capture group name"));
                        }
                        if !self.named_lookup.contains_key(&name) {
                            self.named_lookup.insert(name.clone(), idx);
                            self.named_groups.push((name, idx));
                        }
                        i = j + 1;
                        continue;
                    }
                } else {
                    self.group_count += 1;
                }
            }
            i += 1;
        }
        Ok(())
    }

    fn parse_alternation(&mut self) -> Result<Node, PatternError> {
        let mut branches = vec![self.parse_sequence()?];
        while self.peek() == Some('|') {
            self.bump();
            branches.push(self.parse_sequence()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap_or(Node::Empty))
        } else {
            Ok(Node::Alt(branches))
        }
    }

    fn parse_sequence(&mut self) -> Result<Node, PatternError> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == '|' || ch == ')' {
                break;
            }
            let cap_before = self.group_count;
            let atom = self.parse_atom()?;
            let cap_after = self.group_count;
            let node = self.maybe_parse_quantifier(atom, cap_before + 1, cap_after)?;
            items.push(node);
        }
        if items.is_empty() {
            Ok(Node::Empty)
        } else if items.len() == 1 {
            Ok(items.pop().unwrap_or(Node::Empty))
        } else {
            Ok(Node::Seq(items))
        }
    }

    fn parse_atom(&mut self) -> Result<Node, PatternError> {
        let Some(ch) = self.peek() else {
            return Ok(Node::Empty);
        };
        match ch {
            '^' => {
                self.bump();
                Ok(Node::Anchor(AnchorKind::Start))
            }
            '$' => {
                self.bump();
                Ok(Node::Anchor(AnchorKind::End))
            }
            '.' => {
                self.bump();
                Ok(Node::Dot)
            }
            '(' => self.parse_group(),
            '[' => self.parse_char_class(),
            '\\' => self.parse_escape_atom(),
            '*' | '+' | '?' => Err(self.syntax_err("Nothing to repeat")),
            '{' => {
                if self.peek_quantifier_brace().is_some() {
                    return Err(self.syntax_err("Nothing to repeat"));
                }
                self.bump();
                Ok(Node::Literal('{'))
            }
            _ => {
                self.bump();
                Ok(Node::Literal(ch))
            }
        }
    }

    /// `(?ims-ims: ... )` (ECMAScript 2025): the flags before the hyphen on and those after it
    /// off, inside the group alone - each at most once, none on both sides, and at least one.
    fn parse_modifier_group(&mut self) -> Result<Node, PatternError> {
        let (mut added, mut removed) = (Vec::new(), Vec::new());
        let mut saw_hyphen = false;
        loop {
            match self.bump() {
                Some(':') => break,
                Some('-') if saw_hyphen => {
                    return Err(self.syntax_err("Multiple dashes in flag group"))
                }
                Some('-') => saw_hyphen = true,
                Some(flag @ ('i' | 'm' | 's')) => {
                    if added.contains(&flag) || removed.contains(&flag) {
                        return Err(self.syntax_err("Repeated flag in flag group"));
                    }
                    if saw_hyphen {
                        removed.push(flag);
                    } else {
                        added.push(flag);
                    }
                }
                _ => return Err(self.syntax_err("Invalid group")),
            }
        }
        if added.is_empty() && removed.is_empty() {
            return Err(self.syntax_err("Invalid flag group"));
        }
        let outer = self.flags;
        let mut flags = outer;
        for (flag, on) in added
            .iter()
            .map(|flag| (*flag, true))
            .chain(removed.iter().map(|flag| (*flag, false)))
        {
            match flag {
                'i' => flags.ignore_case = on,
                'm' => flags.multiline = on,
                _ => flags.dot_all = on,
            }
        }
        self.flags = flags;
        let body = self.parse_alternation();
        self.flags = outer;
        let body = body?;
        self.expect_close_paren()?;
        Ok(Node::Modified {
            flags,
            body: Box::new(body),
        })
    }

    fn parse_group(&mut self) -> Result<Node, PatternError> {
        if self.depth >= MAX_PARSE_DEPTH {
            return Err(self.syntax_err("Regular expression too deeply nested"));
        }
        self.depth += 1;
        self.bump(); // '('
        let res = if self.peek() == Some('?') {
            self.bump();
            match self.peek() {
                Some('i' | 'm' | 's' | '-') => self.parse_modifier_group(),
                Some(':') => {
                    self.bump();
                    let body = self.parse_alternation()?;
                    self.expect_close_paren()?;
                    Ok(Node::Group {
                        index: None,
                        body: Box::new(body),
                    })
                }
                Some('=') => {
                    self.bump();
                    let body = self.parse_alternation()?;
                    self.expect_close_paren()?;
                    Ok(Node::Lookaround {
                        positive: true,
                        behind: false,
                        body: Box::new(body),
                    })
                }
                Some('!') => {
                    self.bump();
                    let body = self.parse_alternation()?;
                    self.expect_close_paren()?;
                    Ok(Node::Lookaround {
                        positive: false,
                        behind: false,
                        body: Box::new(body),
                    })
                }
                Some('<') => {
                    self.bump();
                    match self.peek() {
                        Some('=') => {
                            self.bump();
                            let body = self.parse_alternation()?;
                            self.expect_close_paren()?;
                            Ok(Node::Lookaround {
                                positive: true,
                                behind: true,
                                body: Box::new(body),
                            })
                        }
                        Some('!') => {
                            self.bump();
                            let body = self.parse_alternation()?;
                            self.expect_close_paren()?;
                            Ok(Node::Lookaround {
                                positive: false,
                                behind: true,
                                body: Box::new(body),
                            })
                        }
                        _ => {
                            // Named capture group `(?<name>...)`
                            let mut name = String::new();
                            while let Some(c) = self.peek() {
                                if c == '>' {
                                    break;
                                }
                                name.push(c);
                                self.bump();
                            }
                            if self.bump() != Some('>') || name.is_empty() {
                                return Err(self.syntax_err("Invalid capture group name"));
                            }
                            self.group_count += 1;
                            let idx = self.group_count;
                            let body = self.parse_alternation()?;
                            self.expect_close_paren()?;
                            Ok(Node::Group {
                                index: Some(idx),
                                body: Box::new(body),
                            })
                        }
                    }
                }
                _ => Err(self.syntax_err("Invalid group")),
            }
        } else {
            self.group_count += 1;
            let idx = self.group_count;
            let body = self.parse_alternation()?;
            self.expect_close_paren()?;
            Ok(Node::Group {
                index: Some(idx),
                body: Box::new(body),
            })
        };
        self.depth -= 1;
        res
    }

    fn expect_close_paren(&mut self) -> Result<(), PatternError> {
        if self.bump() == Some(')') {
            Ok(())
        } else {
            Err(self.syntax_err("Unterminated group"))
        }
    }

    fn parse_escape_atom(&mut self) -> Result<Node, PatternError> {
        self.bump(); // '\\'
        let Some(ch) = self.bump() else {
            return Err(self.syntax_err("\\ at end of pattern"));
        };
        match ch {
            'b' => Ok(Node::Anchor(AnchorKind::WordBoundary)),
            'B' => Ok(Node::Anchor(AnchorKind::NonWordBoundary)),
            // The letter itself, in a pattern whose groups have no names.
            'k' if self.unicode || !self.named_lookup.is_empty() => {
                if self.bump() != Some('<') {
                    return Err(self.syntax_err("Invalid named reference"));
                }
                let mut name = String::new();
                while let Some(c) = self.peek().filter(|c| *c != '>') {
                    name.push(c);
                    self.bump();
                }
                if self.bump() != Some('>') || name.is_empty() {
                    return Err(self.syntax_err("Invalid capture group name"));
                }
                let group = self.named_lookup.get(&name);
                let unknown = || self.syntax_err("Invalid named capture referenced");
                group.copied().map(Node::Backref).ok_or_else(unknown)
            }
            '1'..='9' => {
                // All the digits are the number of a group, if there is such a group.
                let after = self.pos;
                let mut number = ch as usize - '0' as usize;
                while let Some(digit) = self.peek().and_then(|c| c.to_digit(10)) {
                    number = number.saturating_mul(10).saturating_add(digit as usize);
                    self.bump();
                }
                if number <= self.all_groups {
                    return Ok(Node::Backref(number));
                }
                self.pos = after;
                if self.unicode {
                    return Err(self.syntax_err("Invalid escape"));
                }
                Ok(Node::Literal(self.decode_char_escape(ch)?))
            }
            other => match self.parse_class_escape(other, "Invalid property name")? {
                Some(set) => Ok(Node::CharClass(Arc::new(CharacterClass::of_escape(set)))),
                None => Ok(Node::Literal(self.decode_char_escape(other)?)),
            },
        }
    }

    /// How case is matched where the pattern is being read.
    const fn case_matching(&self) -> CaseMatching {
        CaseMatching::of(self.flags.ignore_case, self.unicode)
    }

    /// `\d`, `\w`, `\s` and what they leave out, and `\p{...}` and `\P{...}` with the `u` or the
    /// `v` flag, the letter `escape` just read; none for an escape that is one character. A name
    /// that no property has is refused as `unknown` says.
    fn parse_class_escape(
        &mut self,
        escape: char,
        unknown: &str,
    ) -> Result<Option<Arc<ClassUnicode>>, PatternError> {
        if !(self.unicode && matches!(escape, 'p' | 'P')) {
            return Ok(class_escape(escape, self.case_matching()));
        }
        let flags = PropertyFlags {
            ignore_case: self.flags.ignore_case,
            unicode_sets: self.source_flags.contains('v'),
        };
        let braces = self
            .chars
            .get(self.pos)
            .map_or("", |(start, _)| &self.src[*start..]);
        match property_in_braces(braces, escape == 'P', flags) {
            Some((property, length)) => {
                // A property's name is ASCII: as many characters as bytes.
                self.pos += length;
                Ok(Some(property))
            }
            None => Err(self.syntax_err(unknown)),
        }
    }

    fn decode_char_escape(&mut self, ch: char) -> Result<char, PatternError> {
        match ch {
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            't' => Ok('\t'),
            'f' => Ok('\x0c'),
            'v' => Ok('\x0b'),
            '0' if self.peek().is_none_or(|c| !c.is_ascii_digit()) => Ok('\0'),
            '0'..='9' if self.unicode => Err(self.syntax_err("Invalid decimal escape")),
            'k' if self.unicode || !self.named_lookup.is_empty() => {
                Err(self.syntax_err("Invalid escape"))
            }
            '0'..='7' => {
                // Octal, up to three digits that come to less than 256.
                let mut value = ch as u32 - '0' as u32;
                for _ in 0..2 {
                    let digit = self.peek().and_then(|c| c.to_digit(8));
                    let Some(digit) = digit.filter(|_| value < 32) else {
                        break;
                    };
                    value = value * 8 + digit;
                    self.bump();
                }
                Ok(char::from_u32(value).unwrap_or('\0'))
            }
            'c' => {
                if let Some(c) = self.peek().filter(|c| c.is_ascii_alphabetic()) {
                    self.bump();
                    Ok(char::from((c as u8) % 32))
                } else if self.unicode {
                    Err(self.syntax_err("Invalid Unicode escape"))
                } else {
                    Ok('c')
                }
            }
            'x' => {
                if let (Some(h1), Some(h2)) = (self.peek(), self.peek_at(1)) {
                    if h1.is_ascii_hexdigit() && h2.is_ascii_hexdigit() {
                        self.bump();
                        self.bump();
                        let s = format!("{h1}{h2}");
                        if let Ok(v) = u32::from_str_radix(&s, 16) {
                            return Ok(char::from_u32(v).unwrap_or('\u{fffd}'));
                        }
                    }
                }
                if self.unicode {
                    Err(self.syntax_err("Invalid escape"))
                } else {
                    Ok('x')
                }
            }
            'u' => {
                if self.unicode && self.peek() == Some('{') {
                    self.bump();
                    let mut hex = String::new();
                    while let Some(c) = self.peek() {
                        if c == '}' {
                            break;
                        }
                        hex.push(c);
                        self.bump();
                    }
                    if self.bump() == Some('}') && !hex.is_empty() {
                        if let Ok(cp) = u32::from_str_radix(&hex, 16) {
                            if let Some(decoded) = char::from_u32(cp) {
                                return Ok(decoded);
                            }
                        }
                    }
                    return Err(self.syntax_err("Invalid Unicode escape"));
                }
                if (0..4).all(|k| self.peek_at(k).is_some_and(|c| c.is_ascii_hexdigit())) {
                    let mut hex = String::with_capacity(4);
                    for _ in 0..4 {
                        if let Some(c) = self.bump() {
                            hex.push(c);
                        }
                    }
                    if let Ok(hi) = u32::from_str_radix(&hex, 16) {
                        if (0xD800..0xDC00).contains(&hi)
                            && self.peek() == Some('\\')
                            && self.peek_at(1) == Some('u')
                            && (2..6)
                                .all(|k| self.peek_at(k).is_some_and(|c| c.is_ascii_hexdigit()))
                        {
                            let save = self.pos;
                            self.bump();
                            self.bump();
                            let mut lo_hex = String::with_capacity(4);
                            for _ in 0..4 {
                                if let Some(c) = self.bump() {
                                    lo_hex.push(c);
                                }
                            }
                            if let Ok(lo) = u32::from_str_radix(&lo_hex, 16) {
                                if (0xDC00..0xE000).contains(&lo) {
                                    let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                    if let Some(decoded) = char::from_u32(cp) {
                                        return Ok(decoded);
                                    }
                                }
                            }
                            self.pos = save;
                        }
                        return Ok(char::from_u32(hi).unwrap_or('\u{fffd}'));
                    }
                }
                if self.unicode {
                    Err(self.syntax_err("Invalid Unicode escape"))
                } else {
                    Ok('u')
                }
            }
            other => Ok(other),
        }
    }

    fn parse_char_class(&mut self) -> Result<Node, PatternError> {
        self.bump(); // '['
        let negated = self.peek() == Some('^');
        if negated {
            self.bump();
        }
        let mut parts = ClassParts::default();
        while self.peek() != Some(']') {
            let first = self.parse_class_atom()?;
            if self.peek() != Some('-') || self.peek_at(1).is_none_or(|c| c == ']') {
                parts.add(first);
                continue;
            }
            self.bump(); // '-'
            let second = self.parse_class_atom()?;
            match (first, second) {
                (ClassPart::Character(low), ClassPart::Character(high)) => {
                    if low > high {
                        return Err(self.syntax_err("Range out of order in character class"));
                    }
                    parts.add_range(low, high);
                }
                // `[+-\d]`: no range where either end is a class, but the two and the hyphen.
                (first, second) => {
                    parts.add(first);
                    parts.add(ClassPart::Character('-'));
                    parts.add(second);
                }
            }
        }
        self.bump(); // ']'
        let class = CharacterClass::new(negated, parts, self.case_matching());
        Ok(Node::CharClass(Arc::new(class)))
    }

    fn parse_class_atom(&mut self) -> Result<ClassPart, PatternError> {
        let Some(ch) = self.bump() else {
            return Err(self.syntax_err("Unterminated character class"));
        };
        if ch != '\\' {
            return Ok(ClassPart::Character(ch));
        }
        let Some(escape) = self.bump() else {
            return Err(self.syntax_err("Unterminated character class"));
        };
        if escape == 'b' {
            return Ok(ClassPart::Character('\x08'));
        }
        let unknown = "Invalid property name in character class";
        match self.parse_class_escape(escape, unknown)? {
            Some(set) => Ok(ClassPart::Escape(set)),
            None => Ok(ClassPart::Character(self.decode_char_escape(escape)?)),
        }
    }

    fn peek_quantifier_brace(&self) -> Option<(usize, Option<usize>, usize)> {
        if self.peek() != Some('{') {
            return None;
        }
        let mut k = 1usize;
        let mut min_str = String::new();
        while let Some(c) = self.peek_at(k).filter(|c| c.is_ascii_digit()) {
            min_str.push(c);
            k += 1;
        }
        if min_str.is_empty() {
            return None;
        }
        let min = min_str.parse::<usize>().ok()?;
        match self.peek_at(k) {
            Some('}') => Some((min, Some(min), k + 1)),
            Some(',') => {
                k += 1;
                let mut max_str = String::new();
                while let Some(c) = self.peek_at(k).filter(|c| c.is_ascii_digit()) {
                    max_str.push(c);
                    k += 1;
                }
                if self.peek_at(k) != Some('}') {
                    return None;
                }
                let max = if max_str.is_empty() {
                    None
                } else {
                    Some(max_str.parse::<usize>().ok()?)
                };
                Some((min, max, k + 1))
            }
            _ => None,
        }
    }

    fn maybe_parse_quantifier(
        &mut self,
        atom: Node,
        capture_start: usize,
        capture_end: usize,
    ) -> Result<Node, PatternError> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.bump();
                (0, None)
            }
            Some('+') => {
                self.bump();
                (1, None)
            }
            Some('?') => {
                self.bump();
                (0, Some(1))
            }
            Some('{') => {
                if let Some((min, max, consumed)) = self.peek_quantifier_brace() {
                    if let Some(mx) = max {
                        if mx < min {
                            return Err(self.syntax_err("numbers out of order in {} quantifier"));
                        }
                    }
                    self.pos += consumed;
                    (min, max)
                } else {
                    return Ok(atom);
                }
            }
            _ => return Ok(atom),
        };
        let greedy = if self.peek() == Some('?') {
            self.bump();
            false
        } else {
            true
        };
        Ok(Node::Repeat {
            body: Box::new(atom),
            min,
            max,
            greedy,
            capture_start,
            capture_end,
        })
    }
}

impl BacktrackRegex {
    /// The expression `pattern` with these flags, as `RegExp.prototype.flags` writes them.
    pub(crate) fn compile(pattern: &str, flags: &str) -> Result<Self, PatternError> {
        let (root, group_count, named_groups) = Parser::new(pattern, flags).parse_all()?;
        let Flags {
            ignore_case,
            multiline,
            dot_all,
        } = Flags::of(flags);
        Ok(Self {
            root,
            group_count,
            named_groups,
            ignore_case,
            multiline,
            dot_all,
            unicode: is_unicode(flags),
            linear: OnceLock::new(),
            tries: OnceLock::new(),
        })
    }

    /// Whether the pattern repeats a part that can match nothing.
    pub(crate) fn repeats_nothing(&self) -> bool {
        linear::repeats_nothing(&self.root)
    }

    /// Whether the pattern repeats a part with a group in it.
    pub(crate) fn repeats_a_group(&self) -> bool {
        linear::repeats_a_group(&self.root)
    }

    /// The pattern as `linear` runs it, compiled when it is first asked for; none for one
    /// that cannot be run so.
    pub(crate) fn linear(&self) -> Option<&LinearRegex> {
        self.linear
            .get_or_init(|| {
                LinearRegex::compile(&self.root, self.group_count, self.flags(), self.unicode)
            })
            .as_ref()
    }

    /// The pattern as `linear` reads a match whose start is known; none for one that cannot
    /// be read so.
    pub(crate) fn reader(&self) -> Option<LinearReader> {
        LinearReader::compile(&self.root, self.group_count, self.flags(), self.unicode)
    }

    /// The pattern as `regex-automata` runs it, with these of its groups; none for one that it
    /// cannot run, and for one that takes more memory than an automaton may.
    pub(crate) fn automaton(&self, groups: WhichCaptures) -> Option<Automaton> {
        let (expression, parts) = expression_of(&self.root, self.flags(), self.unicode)?;
        Automaton::compile(&expression, parts, groups)
    }

    /// The same as it is walked through a long text.
    pub(crate) fn walker(&self) -> Option<Walker> {
        let (expression, _) = expression_of(&self.root, self.flags(), self.unicode)?;
        Walker::compile(&expression)
    }

    fn flags(&self) -> Flags {
        Flags {
            ignore_case: self.ignore_case,
            multiline: self.multiline,
            dot_all: self.dot_all,
        }
    }

    /// The first match from `byte_offset` on, or only one that starts there when `anchored`.
    pub(crate) fn match_within(
        &self,
        text: &str,
        byte_offset: usize,
        anchored: bool,
        visits: &mut Visits,
    ) -> Result<Option<MatchGroups>, PatternError> {
        self.tries
            .get_or_init(|| {
                Tries::compile(&self.root, self.group_count, self.flags(), self.unicode)
            })
            .match_at(text, byte_offset, anchored, visits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first_match(pattern: &str, text: &str) -> Result<Option<MatchGroups>, PatternError> {
        let regex = BacktrackRegex::compile(pattern, "iu")?;
        regex.match_within(text, 0, false, &mut Visits::of_text(text))
    }

    #[test]
    fn a_range_of_letters_holds_those_of_the_other_case() -> Result<(), PatternError> {
        let latin = first_match("(?=[a-z])[a-z]+", "123ABC")?;
        assert_eq!(latin, Some(vec![Some((3, 6))]));
        let greek = first_match("(?=[α-ω])[α-ω]", "Ω")?;
        assert_eq!(greek, Some(vec![Some((0, 2))]));
        Ok(())
    }

    #[test]
    fn a_pattern_that_is_none_is_refused() {
        for pattern in ["(?=a)a)", "(?<b>a)\\k<missing>"] {
            assert!(BacktrackRegex::compile(pattern, "").is_err(), "{pattern}");
        }
    }

    #[test]
    fn unicode_and_non_unicode_escapes_follow_ecmascript_rules() -> Result<(), PatternError> {
        // Without the `u` flag, \u{...} is NOT a braced unicode escape (#21190).
        let repeated_u = crate::JsRegExp::compile(r"^\u{2}$", "")?;
        assert!(repeated_u.test("uu"));
        assert!(!repeated_u.test("\u{0002}"));

        let literal_braced = crate::JsRegExp::compile(r"^\u{1F600}$", "")?;
        assert!(literal_braced.test("u{1F600}"));
        assert!(!literal_braced.test("😀"));

        // With the `u` flag, \u{...} decodes code points and malformed escapes are syntax errors.
        let emoji = crate::JsRegExp::compile(r"^\u{1F600}$", "u")?;
        assert!(emoji.test("😀"));
        assert!(!emoji.test("u{1F600}"));
        assert_eq!(format!("{emoji:?}"), r"/^\u{1F600}$/u");

        for invalid in [
            r"\u{110000}",
            r"\u{}",
            r"\u{zzz}",
            r"\u123",
            r"\xGG",
            r"\c1",
            r"\c",
        ] {
            assert!(
                crate::JsRegExp::compile(invalid, "u").is_err(),
                "expected unicode-mode syntax error for {invalid}"
            );
        }

        // Surrogate pair decoding, \xXX, \cA, and legacy octal escapes.
        assert!(crate::JsRegExp::compile(r"^\uD83D\uDE00$", "u")?.test("😀"));
        assert!(crate::JsRegExp::compile(r"^\uD83D\uDE00$", "")?.test("😀"));
        assert!(crate::JsRegExp::compile(r"^\x41\cA\101$", "")?.test("A\x01A"));
        assert!(crate::JsRegExp::compile(r"^\xGG\u123$", "")?.test("xGGu123"));
        Ok(())
    }
}
