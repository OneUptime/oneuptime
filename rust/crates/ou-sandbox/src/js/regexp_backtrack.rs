//! Bounded step-limited backtracking ECMAScript `RegExp` engine (`#14459` Finding 1).
//!
//! Handles ECMAScript regular expression features that linear-time NFA/DFA engines
//! (`regex-automata`) reject or model differently:
//! - Positive and negative lookahead (`(?=...)`, `(?!...)`)
//! - Positive and negative lookbehind (`(?<=...)`, `(?<!...)`)
//! - Numbered backreferences (`\1`..`\99`) and named backreferences (`\k<name>`)
//! - Large bounded quantifiers (`\w{1,255}`, `a{1,10000}`) in O(1) compiled memory
//! - ECMAScript LineTerminators (`\n`, `\r`, `\u2028`, `\u2029`) for `.`, `^`, `$` with `/m` & `/s`
//! - ASCII `\w`, `\W`, `\d`, `\D`, `\b`, `\B` and identity escapes in non-unicode mode
//! - ECMAScript 2025 modifier groups (`(?i:...)`, `(?-i:...)`, `(?ims-ims:...)`), which turn the
//!   `i`, `m` and `s` flags on or off inside the group alone
//!
//! Execution is strictly step-bounded (`MAX_BACKTRACK_STEPS`) so catastrophic backtracking
//! terminates cleanly instead of stalling the sandbox thread.

use crate::error::SandboxError;
use crate::host::HostRuntime;
use crate::js::regexp::MatchGroups;
use crate::js::regexp_case;
use crate::js::regexp_linear::{self, LinearRegex};
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Clone, Copy)]
struct RepeatSpec<'r> {
    body: &'r Node,
    min: usize,
    max: Option<usize>,
    greedy: bool,
    capture_start: usize,
    capture_end: usize,
}

/// Maximum backtracking steps (work beyond linear forward scanning) across an
/// entire regex execution (cumulative across all start positions and global
/// matches; prevents ReDoS hangs).
const MAX_BACKTRACK_STEPS: usize = 500_000;

/// Linear forward-scan step allowance granted when matching strictly advances
/// to a new furthest byte offset (high-water mark). Capped tightly by
/// [`MAX_LINEAR_STEP_CREDIT`] so a long linear prefix cannot stockpile a large
/// backtracking bank before hitting a catastrophic suffix.
const LINEAR_STEPS_PER_NEW_BYTE: usize = 32;
const MAX_LINEAR_STEP_CREDIT: usize = 512;

/// Maximum backtracking matcher recursion depth (prevents native stack overflow
/// on deep quantified groups or alternations).
const MAX_MATCH_RECURSION_DEPTH: usize = 512;

/// Interval (in total matcher steps) at which the host wall-clock deadline,
/// memory, and fuel budgets are checked during matching.
const HOST_BUDGET_CHECK_MASK: usize = 0x3ff;

/// Cumulative execution budget shared across start positions and global matches.
///
/// Separates O(N) linear forward scanning (strictly advancing the furthest byte
/// position reached) from backtracking/re-scanning work so:
/// - linear scans across large inputs (400 KB–2 MB+) do not exhaust the
///   backtracking cap,
/// - catastrophic or quadratic backtracking still aborts quickly once
///   [`MAX_BACKTRACK_STEPS`] non-advancing steps accumulate, and
/// - host wall-clock / fuel budgets are checked every 1,024 total steps.
#[derive(Debug, Default)]
pub(crate) struct BacktrackBudget {
    total_steps: usize,
    backtrack_steps: usize,
    high_water_byte: usize,
    has_high_water: bool,
    linear_credit: usize,
}

impl BacktrackBudget {
    fn advance_to(&mut self, byte_pos: usize) {
        if !self.has_high_water {
            self.has_high_water = true;
            self.high_water_byte = byte_pos;
            self.linear_credit = MAX_LINEAR_STEP_CREDIT;
        } else if byte_pos > self.high_water_byte {
            let delta = byte_pos - self.high_water_byte;
            self.high_water_byte = byte_pos;
            let grant = delta.saturating_mul(LINEAR_STEPS_PER_NEW_BYTE);
            self.linear_credit = self
                .linear_credit
                .saturating_add(grant)
                .min(MAX_LINEAR_STEP_CREDIT);
        }
    }

    fn step(&mut self, host: Option<&HostRuntime>) -> Result<(), SandboxError> {
        self.total_steps = self.total_steps.saturating_add(1);
        if self.linear_credit > 0 {
            self.linear_credit -= 1;
        } else {
            self.backtrack_steps = self.backtrack_steps.saturating_add(1);
            if self.backtrack_steps > MAX_BACKTRACK_STEPS {
                return Err(SandboxError::RuntimeError(
                    "RangeError: Regular expression execution step limit exceeded".to_string(),
                ));
            }
        }
        if (self.total_steps & HOST_BUDGET_CHECK_MASK) == 0 {
            if let Some(host) = host {
                host.check_budget((HOST_BUDGET_CHECK_MASK + 1) as u64)?;
            }
        }
        Ok(())
    }
}

/// Maximum parser recursion depth for nested regex groups.
const MAX_PARSE_DEPTH: usize = 128;

type ParsedPattern = (Node, usize, Vec<(String, usize)>);
type CaptureSlots = Vec<Option<(usize, usize)>>;
type MatchOutcome = Result<Option<(usize, CaptureSlots)>, SandboxError>;
type MatchCont<'c, 'a> = &'c mut dyn FnMut(&mut Matcher<'a>, usize, CaptureSlots) -> MatchOutcome;

#[derive(Debug, Clone)]
pub struct BacktrackRegex {
    root: Node,
    pub group_count: usize,
    pub named_groups: Vec<(String, usize)>,
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub unicode: bool,
    linear: OnceLock<Option<LinearRegex>>,
}

#[derive(Debug, Clone)]
pub struct BacktrackMatch {
    pub byte_start: usize,
    pub byte_end: usize,
    pub groups: MatchGroups,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Node {
    Empty,
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Literal(char),
    Dot,
    CharClass {
        negated: bool,
        items: Vec<ClassItem>,
    },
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
pub(super) struct Flags {
    pub(super) ignore_case: bool,
    pub(super) multiline: bool,
    pub(super) dot_all: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum ClassItem {
    Single(char),
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AnchorKind {
    Start,
    End,
    WordBoundary,
    NonWordBoundary,
}

pub(super) fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

pub(super) fn is_ascii_word(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn is_js_whitespace(ch: char) -> bool {
    ou_config::js::is_whitespace(ch)
}

/// How characters of another case match: not at all, as JavaScript's `i` flag does without the
/// `u` flag (`regexp_case`), or with it, as Unicode folds case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaseMatching {
    Exact,
    JavaScript,
    Unicode,
}

impl CaseMatching {
    const fn of(ignore_case: bool, unicode: bool) -> Self {
        match (ignore_case, unicode) {
            (false, _) => Self::Exact,
            (true, false) => Self::JavaScript,
            (true, true) => Self::Unicode,
        }
    }
}

fn chars_equal(a: char, b: char, case: CaseMatching) -> bool {
    if a == b {
        return true;
    }
    match case {
        CaseMatching::Exact => false,
        CaseMatching::JavaScript => regexp_case::matches(a, b),
        CaseMatching::Unicode if a.is_ascii() && b.is_ascii() => a.eq_ignore_ascii_case(&b),
        CaseMatching::Unicode => a.to_lowercase().eq(b.to_lowercase()),
    }
}

fn class_item_matches(item: &ClassItem, ch: char, case: CaseMatching) -> bool {
    match item {
        ClassItem::Single(target) => chars_equal(*target, ch, case),
        ClassItem::Range(lo, hi) => {
            if case == CaseMatching::Exact {
                ch >= *lo && ch <= *hi
            } else if case == CaseMatching::JavaScript {
                regexp_case::in_range(ch, *lo, *hi)
            } else if lo.is_ascii() && hi.is_ascii() && ch.is_ascii() {
                let c = ch.to_ascii_lowercase();
                let l = lo.to_ascii_lowercase();
                let h = hi.to_ascii_lowercase();
                (ch >= *lo && ch <= *hi)
                    || (l <= h && c >= l && c <= h)
                    || (ch.to_ascii_uppercase() >= lo.to_ascii_uppercase()
                        && ch.to_ascii_uppercase() <= hi.to_ascii_uppercase())
            } else {
                let c_lo = ch.to_lowercase().next().unwrap_or(ch);
                let l_lo = lo.to_lowercase().next().unwrap_or(*lo);
                let h_lo = hi.to_lowercase().next().unwrap_or(*hi);
                (ch >= *lo && ch <= *hi) || (l_lo <= h_lo && c_lo >= l_lo && c_lo <= h_lo)
            }
        }
        ClassItem::Digit(neg) => ch.is_ascii_digit() ^ *neg,
        ClassItem::Word(neg) => is_ascii_word(ch) ^ *neg,
        ClassItem::Space(neg) => is_js_whitespace(ch) ^ *neg,
    }
}

impl Node {
    /// Whether a part of the pattern that reads one character reads `ch`, with these flags and
    /// with the `u` flag or without it.
    pub(super) fn reads(&self, ch: char, flags: Flags, unicode: bool) -> bool {
        let case = CaseMatching::of(flags.ignore_case, unicode);
        match self {
            Node::Literal(expected) => chars_equal(*expected, ch, case),
            Node::Dot => flags.dot_all || !is_line_terminator(ch),
            Node::CharClass { negated, items } => {
                items.iter().any(|item| class_item_matches(item, ch, case)) ^ *negated
            }
            _ => false,
        }
    }
}

struct Parser<'a> {
    src: &'a str,
    chars: Vec<(usize, char)>,
    pos: usize,
    unicode: bool,
    /// The flags the part of the pattern being read is read with.
    flags: Flags,
    group_count: usize,
    named_groups: Vec<(String, usize)>,
    named_lookup: HashMap<String, usize>,
    pending_named_backrefs: Vec<String>,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str, unicode: bool, flags: Flags) -> Self {
        let chars: Vec<(usize, char)> = src.char_indices().collect();
        Self {
            src,
            chars,
            pos: 0,
            unicode,
            flags,
            group_count: 0,
            named_groups: Vec::new(),
            named_lookup: HashMap::new(),
            pending_named_backrefs: Vec::new(),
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

    fn syntax_err(&self, msg: &str) -> SandboxError {
        SandboxError::SyntaxError(format!("Invalid regular expression: /{}/: {msg}", self.src))
    }

    fn parse_all(mut self) -> Result<ParsedPattern, SandboxError> {
        // Pre-scan capturing group names & count so forward/named backrefs resolve accurately.
        self.prescan_groups()?;
        let total_groups = self.group_count;
        self.group_count = 0;
        self.pos = 0;
        let root = self.parse_alternation()?;
        if self.pos < self.chars.len() {
            return Err(self.syntax_err("Unmatched ')'"));
        }
        // Validate any named backreferences exist.
        for name in &self.pending_named_backrefs {
            if !self.named_lookup.contains_key(name) {
                return Err(self.syntax_err(&format!("Invalid named capture referenced: {name}")));
            }
        }
        let final_groups = self.group_count.max(total_groups);
        Ok((root, final_groups, self.named_groups))
    }

    fn prescan_groups(&mut self) -> Result<(), SandboxError> {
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

    fn parse_alternation(&mut self) -> Result<Node, SandboxError> {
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

    fn parse_sequence(&mut self) -> Result<Node, SandboxError> {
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

    fn parse_atom(&mut self) -> Result<Node, SandboxError> {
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
    fn parse_modifier_group(&mut self) -> Result<Node, SandboxError> {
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

    fn parse_group(&mut self) -> Result<Node, SandboxError> {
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

    fn expect_close_paren(&mut self) -> Result<(), SandboxError> {
        if self.bump() == Some(')') {
            Ok(())
        } else {
            Err(self.syntax_err("Unterminated group"))
        }
    }

    fn parse_escape_atom(&mut self) -> Result<Node, SandboxError> {
        self.bump(); // '\\'
        let Some(ch) = self.bump() else {
            return Err(self.syntax_err("\\ at end of pattern"));
        };
        match ch {
            'b' => Ok(Node::Anchor(AnchorKind::WordBoundary)),
            'B' => Ok(Node::Anchor(AnchorKind::NonWordBoundary)),
            'd' => Ok(Node::CharClass {
                negated: false,
                items: vec![ClassItem::Digit(false)],
            }),
            'D' => Ok(Node::CharClass {
                negated: false,
                items: vec![ClassItem::Digit(true)],
            }),
            'w' => Ok(Node::CharClass {
                negated: false,
                items: vec![ClassItem::Word(false)],
            }),
            'W' => Ok(Node::CharClass {
                negated: false,
                items: vec![ClassItem::Word(true)],
            }),
            's' => Ok(Node::CharClass {
                negated: false,
                items: vec![ClassItem::Space(false)],
            }),
            'S' => Ok(Node::CharClass {
                negated: false,
                items: vec![ClassItem::Space(true)],
            }),
            'k' if self.peek() == Some('<') => {
                self.bump();
                let mut name = String::new();
                while let Some(c) = self.peek() {
                    if c == '>' {
                        break;
                    }
                    name.push(c);
                    self.bump();
                }
                if self.bump() != Some('>') || name.is_empty() {
                    return Err(self.syntax_err("Invalid named capture referenced"));
                }
                if let Some(&idx) = self.named_lookup.get(&name) {
                    Ok(Node::Backref(idx))
                } else {
                    self.pending_named_backrefs.push(name);
                    Ok(Node::Backref(0))
                }
            }
            '1'..='9' => {
                let mut num = (ch as u8 - b'0') as usize;
                while let Some(d) = self.peek().filter(|c| c.is_ascii_digit()) {
                    let next_num = num
                        .saturating_mul(10)
                        .saturating_add((d as u8 - b'0') as usize);
                    // In JS, multi-digit backrefs only consume extra digits when within group count or octal.
                    if next_num <= 99 {
                        num = next_num;
                        self.bump();
                    } else {
                        break;
                    }
                }
                Ok(Node::Backref(num))
            }
            other => Ok(Node::Literal(self.decode_char_escape(other)?)),
        }
    }

    fn decode_char_escape(&mut self, ch: char) -> Result<char, SandboxError> {
        match ch {
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            't' => Ok('\t'),
            'f' => Ok('\x0c'),
            'v' => Ok('\x0b'),
            '0' => {
                if self.peek().is_none_or(|c| !c.is_ascii_digit()) {
                    Ok('\0')
                } else if self.unicode {
                    Err(self.syntax_err("Invalid decimal escape"))
                } else {
                    // Legacy octal escape in non-unicode mode
                    let mut val = 0u32;
                    for _ in 0..2 {
                        if let Some(d) = self.peek().filter(|c| ('0'..='7').contains(c)) {
                            val = val * 8 + (d as u32 - '0' as u32);
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    Ok(char::from_u32(val).unwrap_or('\0'))
                }
            }
            'c' => {
                if let Some(c) = self.peek().filter(|c| c.is_ascii_alphabetic()) {
                    self.bump();
                    Ok(char::from((c as u8) % 32))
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
                Ok('x')
            }
            'u' => {
                if self.peek() == Some('{') {
                    let save = self.pos;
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
                    self.pos = save;
                    return Ok('u');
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
                Ok('u')
            }
            other => Ok(other),
        }
    }

    fn parse_char_class(&mut self) -> Result<Node, SandboxError> {
        self.bump(); // '['
        let negated = if self.peek() == Some('^') {
            self.bump();
            true
        } else {
            false
        };
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ']' {
                self.bump();
                return Ok(Node::CharClass { negated, items });
            }
            let first = self.parse_class_atom()?;
            if self.peek() == Some('-') && self.peek_at(1).is_some_and(|c| c != ']') {
                if let ClassItem::Single(lo) = first {
                    let save = self.pos;
                    self.bump(); // '-'
                    let second = self.parse_class_atom()?;
                    if let ClassItem::Single(hi) = second {
                        if lo > hi {
                            return Err(self.syntax_err("Range out of order in character class"));
                        }
                        items.push(ClassItem::Range(lo, hi));
                        continue;
                    }
                    self.pos = save;
                }
            }
            items.push(first);
        }
        Err(self.syntax_err("Unterminated character class"))
    }

    fn parse_class_atom(&mut self) -> Result<ClassItem, SandboxError> {
        let Some(ch) = self.bump() else {
            return Err(self.syntax_err("Unterminated character class"));
        };
        if ch != '\\' {
            return Ok(ClassItem::Single(ch));
        }
        let Some(esc) = self.bump() else {
            return Err(self.syntax_err("Unterminated character class"));
        };
        match esc {
            'd' => Ok(ClassItem::Digit(false)),
            'D' => Ok(ClassItem::Digit(true)),
            'w' => Ok(ClassItem::Word(false)),
            'W' => Ok(ClassItem::Word(true)),
            's' => Ok(ClassItem::Space(false)),
            'S' => Ok(ClassItem::Space(true)),
            'b' => Ok(ClassItem::Single('\x08')),
            other => Ok(ClassItem::Single(self.decode_char_escape(other)?)),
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
    ) -> Result<Node, SandboxError> {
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

struct Matcher<'a> {
    text: &'a str,
    chars: &'a [(usize, char)],
    budget: &'a mut BacktrackBudget,
    depth: usize,
    host: Option<&'a HostRuntime>,
    /// The flags the node being matched is read with: the expression's own, or those of the
    /// modifier group it is in.
    flags: Flags,
    /// The expression's `u` flag, which decides how case is folded where `i` holds.
    unicode: bool,
}

fn is_single_char_atom(node: &Node) -> bool {
    matches!(node, Node::Literal(_) | Node::Dot | Node::CharClass { .. })
}

/// Returns `true` when two single-character atoms cannot both match any
/// character under `cm`. Allows greedy single-char repeats followed by a
/// disjoint atom (e.g. `[^\]]{1,240}\]`, `"[^"]{1,240}"`) to skip impossible
/// backtracking counts.
fn single_char_atoms_disjoint(a: &Node, b: &Node, cm: CaseMatching) -> bool {
    match (a, b) {
        (Node::Literal(x), Node::Literal(y)) => !chars_equal(*x, *y, cm),
        (
            Node::CharClass {
                negated: true,
                items,
            },
            Node::Literal(y),
        )
        | (
            Node::Literal(y),
            Node::CharClass {
                negated: true,
                items,
            },
        ) => items
            .iter()
            .any(|it| matches!(it, ClassItem::Single(x) if chars_equal(*x, *y, cm))),
        (
            Node::CharClass {
                negated: false,
                items,
            },
            Node::Literal(y),
        )
        | (
            Node::Literal(y),
            Node::CharClass {
                negated: false,
                items,
            },
        ) => !items.iter().any(|it| class_item_matches(it, *y, cm)),
        _ => false,
    }
}

impl<'a> Matcher<'a> {
    fn new(
        re: &BacktrackRegex,
        text: &'a str,
        chars: &'a [(usize, char)],
        host: Option<&'a HostRuntime>,
        budget: &'a mut BacktrackBudget,
    ) -> Self {
        Self {
            text,
            chars,
            budget,
            depth: 0,
            host,
            flags: Flags {
                ignore_case: re.ignore_case,
                multiline: re.multiline,
                dot_all: re.dot_all,
            },
            unicode: re.unicode,
        }
    }

    /// How case is matched where the node being matched is read: as JavaScript folds it, or
    /// Unicode with the `u` flag, wherever `i` holds - the expression's own, or its modifier
    /// group's.
    const fn case_matching(&self) -> CaseMatching {
        CaseMatching::of(self.flags.ignore_case, self.unicode)
    }

    fn byte_offset_of(&self, char_idx: usize) -> usize {
        self.chars
            .get(char_idx)
            .map(|(b, _)| *b)
            .unwrap_or(self.text.len())
    }

    fn char_index_for_byte(&self, byte_offset: usize) -> usize {
        self.chars
            .binary_search_by_key(&byte_offset, |(b, _)| *b)
            .unwrap_or_else(|idx| idx)
    }

    fn advance_to(&mut self, char_idx: usize) {
        let byte_pos = self.byte_offset_of(char_idx);
        self.budget.advance_to(byte_pos);
    }

    fn step(&mut self) -> Result<(), SandboxError> {
        self.budget.step(self.host)
    }

    fn enter_recursion(&mut self) -> Result<(), SandboxError> {
        if self.depth >= MAX_MATCH_RECURSION_DEPTH {
            return Err(SandboxError::RuntimeError(
                "RangeError: Regular expression recursion limit exceeded".to_string(),
            ));
        }
        self.depth += 1;
        Ok(())
    }

    fn matches_single_char(&self, node: &Node, pos: usize) -> bool {
        self.chars
            .get(pos)
            .is_some_and(|&(_, ch)| node.reads(ch, self.flags, self.unicode))
    }

    /// Evaluates `node` starting at `pos` with current `caps`, invoking `cont` with
    /// `(next_pos, next_caps)` and returning the first successful match state.
    fn eval_node(
        &mut self,
        node: &Node,
        pos: usize,
        caps: CaptureSlots,
        cont: MatchCont<'_, 'a>,
    ) -> MatchOutcome {
        self.advance_to(pos);
        self.step()?;
        self.enter_recursion()?;
        let res = self.eval_node_inner(node, pos, caps, cont);
        self.depth -= 1;
        res
    }

    fn eval_node_inner(
        &mut self,
        node: &Node,
        pos: usize,
        caps: CaptureSlots,
        cont: MatchCont<'_, 'a>,
    ) -> MatchOutcome {
        match node {
            Node::Empty => cont(self, pos, caps),
            Node::Seq(nodes) => self.eval_seq(nodes, pos, caps, cont),
            Node::Alt(branches) => {
                for branch in branches {
                    if let Some(res) = self.eval_node(branch, pos, caps.clone(), cont)? {
                        return Ok(Some(res));
                    }
                }
                Ok(None)
            }
            Node::Literal(_) | Node::Dot | Node::CharClass { .. } => {
                if self.matches_single_char(node, pos) {
                    cont(self, pos + 1, caps)
                } else {
                    Ok(None)
                }
            }
            Node::Anchor(kind) => {
                let ok = match kind {
                    AnchorKind::Start => {
                        pos == 0
                            || (self.flags.multiline
                                && pos > 0
                                && is_line_terminator(self.chars[pos - 1].1))
                    }
                    AnchorKind::End => {
                        pos == self.chars.len()
                            || (self.flags.multiline
                                && pos < self.chars.len()
                                && is_line_terminator(self.chars[pos].1))
                    }
                    AnchorKind::WordBoundary => {
                        let before = pos > 0 && is_ascii_word(self.chars[pos - 1].1);
                        let after = pos < self.chars.len() && is_ascii_word(self.chars[pos].1);
                        before != after
                    }
                    AnchorKind::NonWordBoundary => {
                        let before = pos > 0 && is_ascii_word(self.chars[pos - 1].1);
                        let after = pos < self.chars.len() && is_ascii_word(self.chars[pos].1);
                        before == after
                    }
                };
                if ok {
                    cont(self, pos, caps)
                } else {
                    Ok(None)
                }
            }
            Node::Group { index, body } => {
                let start = pos;
                let idx = *index;
                self.eval_node(body, pos, caps, &mut |m, end_pos, mut next_caps| {
                    if let Some(g) = idx {
                        if g < next_caps.len() {
                            next_caps[g] = Some((start, end_pos));
                        }
                    }
                    cont(m, end_pos, next_caps)
                })
            }
            Node::Repeat {
                body,
                min,
                max,
                greedy,
                capture_start,
                capture_end,
            } => {
                let spec = RepeatSpec {
                    body,
                    min: *min,
                    max: *max,
                    greedy: *greedy,
                    capture_start: *capture_start,
                    capture_end: *capture_end,
                };
                if is_single_char_atom(body) {
                    self.eval_repeat_single_char(spec, pos, caps, cont)
                } else {
                    self.eval_repeat(spec, 0, pos, caps, cont)
                }
            }
            Node::Lookaround {
                positive,
                behind,
                body,
            } => {
                let found = if !*behind {
                    self.eval_node(body, pos, caps.clone(), &mut |_, end_p, c| {
                        Ok(Some((end_p, c)))
                    })?
                } else {
                    self.eval_lookbehind(body, pos, &caps)?
                };
                match (positive, found) {
                    (true, Some((_, updated_caps))) => cont(self, pos, updated_caps),
                    (false, None) => cont(self, pos, caps),
                    _ => Ok(None),
                }
            }
            Node::Modified { flags, body } => {
                // Its body with its flags; what follows it with the flags around it, given back
                // when what follows fails and the body is tried another way.
                let outer = self.flags;
                self.flags = *flags;
                let found = self.eval_node(body, pos, caps, &mut |m, end_pos, next_caps| {
                    let inner = m.flags;
                    m.flags = outer;
                    let found = cont(m, end_pos, next_caps);
                    m.flags = inner;
                    found
                });
                self.flags = outer;
                found
            }
            Node::Backref(group_idx) => {
                if *group_idx == 0 || *group_idx >= caps.len() {
                    return Ok(None);
                }
                let Some((cap_start, cap_end)) = caps[*group_idx] else {
                    // Per ECMAScript, an unmatched capture group matches empty string.
                    return cont(self, pos, caps);
                };
                let cap_len = cap_end.saturating_sub(cap_start);
                if pos + cap_len > self.chars.len() {
                    return Ok(None);
                }
                for offset in 0..cap_len {
                    if !chars_equal(
                        self.chars[cap_start + offset].1,
                        self.chars[pos + offset].1,
                        self.case_matching(),
                    ) {
                        return Ok(None);
                    }
                }
                cont(self, pos + cap_len, caps)
            }
        }
    }

    fn eval_seq(
        &mut self,
        nodes: &[Node],
        pos: usize,
        caps: CaptureSlots,
        cont: MatchCont<'_, 'a>,
    ) -> MatchOutcome {
        let mut idx = 0usize;
        let mut cur_pos = pos;
        while idx < nodes.len() {
            match &nodes[idx] {
                Node::Empty => {
                    idx += 1;
                }
                atom if is_single_char_atom(atom) => {
                    self.advance_to(cur_pos);
                    self.step()?;
                    if self.matches_single_char(atom, cur_pos) {
                        cur_pos += 1;
                        idx += 1;
                    } else {
                        return Ok(None);
                    }
                }
                Node::Repeat {
                    body,
                    min,
                    max,
                    greedy: true,
                    ..
                } if is_single_char_atom(body)
                    && nodes.get(idx + 1).is_some_and(|next| {
                        is_single_char_atom(next)
                            && single_char_atoms_disjoint(body, next, self.case_matching())
                    }) =>
                {
                    let available = self.chars.len().saturating_sub(cur_pos);
                    if available < *min {
                        return Ok(None);
                    }
                    let upper = max.map_or(available, |mx| mx.min(available));
                    let mut matched = 0usize;
                    while matched < upper {
                        self.advance_to(cur_pos + matched);
                        self.step()?;
                        if self.matches_single_char(body, cur_pos + matched) {
                            matched += 1;
                        } else {
                            break;
                        }
                    }
                    if matched < *min {
                        return Ok(None);
                    }
                    cur_pos += matched;
                    idx += 1;
                }
                _ => break,
            }
        }
        match &nodes[idx..] {
            [] => cont(self, cur_pos, caps),
            [only] => self.eval_node(only, cur_pos, caps, cont),
            [first, rest @ ..] => {
                self.eval_node(first, cur_pos, caps, &mut |m, next_pos, next_caps| {
                    m.eval_seq(rest, next_pos, next_caps, cont)
                })
            }
        }
    }

    /// Iterative O(1)-stack matcher for quantified single-character atoms
    /// (`Literal`, `Dot`, `CharClass`), which hold no captures and advance by
    /// exactly one character per repetition.
    fn eval_repeat_single_char(
        &mut self,
        spec: RepeatSpec<'_>,
        pos: usize,
        caps: CaptureSlots,
        cont: MatchCont<'_, 'a>,
    ) -> MatchOutcome {
        let RepeatSpec {
            body,
            min,
            max,
            greedy,
            ..
        } = spec;
        let available = self.chars.len().saturating_sub(pos);
        if available < min {
            return Ok(None);
        }
        let upper = max.map_or(available, |mx| mx.min(available));
        if greedy {
            let mut matched = 0usize;
            while matched < upper {
                self.advance_to(pos + matched);
                self.step()?;
                if self.matches_single_char(body, pos + matched) {
                    matched += 1;
                } else {
                    break;
                }
            }
            if matched < min {
                return Ok(None);
            }
            let mut final_caps = Some(caps);
            for count in (min..=matched).rev() {
                self.step()?;
                let attempt_caps = if count == min {
                    final_caps.take().unwrap_or_default()
                } else {
                    final_caps.as_ref().cloned().unwrap_or_default()
                };
                if let Some(res) = cont(self, pos + count, attempt_caps)? {
                    return Ok(Some(res));
                }
            }
            Ok(None)
        } else {
            let mut count = 0usize;
            while count < min {
                self.advance_to(pos + count);
                self.step()?;
                if self.matches_single_char(body, pos + count) {
                    count += 1;
                } else {
                    return Ok(None);
                }
            }
            loop {
                self.advance_to(pos + count);
                self.step()?;
                if let Some(res) = cont(self, pos + count, caps.clone())? {
                    return Ok(Some(res));
                }
                if count >= upper || !self.matches_single_char(body, pos + count) {
                    return Ok(None);
                }
                count += 1;
            }
        }
    }

    fn eval_repeat(
        &mut self,
        spec: RepeatSpec<'_>,
        count: usize,
        pos: usize,
        caps: CaptureSlots,
        cont: MatchCont<'_, 'a>,
    ) -> MatchOutcome {
        self.step()?;
        self.enter_recursion()?;
        let res = self.eval_repeat_inner(spec, count, pos, caps, cont);
        self.depth -= 1;
        res
    }

    fn eval_repeat_inner(
        &mut self,
        spec: RepeatSpec<'_>,
        count: usize,
        pos: usize,
        caps: CaptureSlots,
        cont: MatchCont<'_, 'a>,
    ) -> MatchOutcome {
        let RepeatSpec {
            body,
            min,
            max,
            greedy,
            capture_start,
            capture_end,
        } = spec;
        if count < min {
            let mut cleared = caps;
            if count > 0 {
                for g in capture_start..=capture_end {
                    if g < cleared.len() {
                        cleared[g] = None;
                    }
                }
            }
            return self.eval_node(body, pos, cleared, &mut |m, next_pos, next_caps| {
                m.eval_repeat(spec, count + 1, next_pos, next_caps, cont)
            });
        }

        let can_more = max.is_none_or(|mx| count < mx);
        if !can_more {
            return cont(self, pos, caps);
        }

        if !greedy {
            if let Some(res) = cont(self, pos, caps.clone())? {
                return Ok(Some(res));
            }
            let mut cleared = caps;
            for g in capture_start..=capture_end {
                if g < cleared.len() {
                    cleared[g] = None;
                }
            }
            let start_pos = pos;
            return self.eval_node(body, pos, cleared, &mut |m, next_pos, next_caps| {
                // Zero-width repetition guard (ECMAScript RepeatMatcher): prevent infinite loop.
                if next_pos == start_pos {
                    return Ok(None);
                }
                m.eval_repeat(spec, count + 1, next_pos, next_caps, cont)
            });
        }

        // Greedy: try repeating first, then fall back to `cont`.
        let mut cleared = caps.clone();
        for g in capture_start..=capture_end {
            if g < cleared.len() {
                cleared[g] = None;
            }
        }
        let start_pos = pos;
        let tried_more = self.eval_node(body, pos, cleared, &mut |m, next_pos, next_caps| {
            if next_pos == start_pos {
                return Ok(None);
            }
            m.eval_repeat(spec, count + 1, next_pos, next_caps, cont)
        })?;
        if tried_more.is_some() {
            return Ok(tried_more);
        }
        cont(self, pos, caps)
    }

    /// Evaluates a lookbehind assertion `(?<=body)` ending at `end_pos` by searching
    /// starting positions from `end_pos` backwards down to `0` (rightmost-first matching
    /// ECMAScript lookbehind semantics).
    fn eval_lookbehind(
        &mut self,
        body: &Node,
        end_pos: usize,
        caps: &[Option<(usize, usize)>],
    ) -> MatchOutcome {
        for start in (0..=end_pos).rev() {
            self.step()?;
            if let Some(res) =
                self.eval_node(body, start, caps.to_vec(), &mut |_, reached, c| {
                    if reached == end_pos {
                        Ok(Some((reached, c)))
                    } else {
                        Ok(None)
                    }
                })?
            {
                return Ok(Some(res));
            }
        }
        Ok(None)
    }
}

impl BacktrackRegex {
    pub fn compile(
        pattern: &str,
        ignore_case: bool,
        multiline: bool,
        dot_all: bool,
        unicode: bool,
    ) -> Result<Self, SandboxError> {
        let parser = Parser::new(
            pattern,
            unicode,
            Flags {
                ignore_case,
                multiline,
                dot_all,
            },
        );
        let (root, group_count, named_groups) = parser.parse_all()?;
        Ok(Self {
            root,
            group_count,
            named_groups,
            ignore_case,
            multiline,
            dot_all,
            unicode,
            linear: OnceLock::new(),
        })
    }

    /// Whether the pattern repeats a part that can match nothing.
    pub(super) fn repeats_nothing(&self) -> bool {
        regexp_linear::repeats_nothing(&self.root)
    }

    /// Whether the pattern repeats a part with a group in it.
    pub(super) fn repeats_a_group(&self) -> bool {
        regexp_linear::repeats_a_group(&self.root)
    }

    /// The pattern as `regexp_linear` runs it, compiled when it is first asked for; none for one
    /// that cannot be run so.
    pub(super) fn linear(&self) -> Option<&LinearRegex> {
        let flags = Flags {
            ignore_case: self.ignore_case,
            multiline: self.multiline,
            dot_all: self.dot_all,
        };
        self.linear
            .get_or_init(|| LinearRegex::compile(&self.root, self.group_count, flags, self.unicode))
            .as_ref()
    }

    pub fn match_at(
        &self,
        text: &str,
        byte_offset: usize,
        anchored: bool,
    ) -> Option<BacktrackMatch> {
        let mut budget = BacktrackBudget::default();
        self.match_at_budgeted(text, None, byte_offset, anchored, None, &mut budget)
            .ok()
            .flatten()
    }

    pub(crate) fn match_at_budgeted(
        &self,
        text: &str,
        precomputed_chars: Option<&[(usize, char)]>,
        byte_offset: usize,
        anchored: bool,
        host: Option<&HostRuntime>,
        budget: &mut BacktrackBudget,
    ) -> Result<Option<BacktrackMatch>, SandboxError> {
        if byte_offset > text.len() {
            return Ok(None);
        }
        let owned_chars;
        let chars = match precomputed_chars {
            Some(c) => c,
            None => {
                owned_chars = text.char_indices().collect::<Vec<_>>();
                &owned_chars
            }
        };
        let mut matcher = Matcher::new(self, text, chars, host, budget);
        let start_char = matcher.char_index_for_byte(byte_offset);
        let max_start = if anchored {
            start_char
        } else {
            matcher.chars.len()
        };
        let slot_count = self.group_count + 1;

        // `matcher.budget` is strictly cumulative across all start positions and
        // global matches: linear forward progress advances the high-water mark
        // with a small capped credit, while non-advancing backtracking burns
        // `MAX_BACKTRACK_STEPS` so catastrophic patterns abort quickly.
        for pos in start_char..=max_start {
            matcher.advance_to(pos);
            matcher.step()?;
            let caps = vec![None; slot_count];
            if let Some((end_char, mut final_caps)) =
                matcher.eval_node(&self.root, pos, caps, &mut |_, end_p, c| {
                    Ok(Some((end_p, c)))
                })?
            {
                final_caps[0] = Some((pos, end_char));
                let byte_start = matcher.byte_offset_of(pos);
                let byte_end = matcher.byte_offset_of(end_char);
                let groups = final_caps
                    .into_iter()
                    .map(|opt| {
                        opt.map(|(s, e)| (matcher.byte_offset_of(s), matcher.byte_offset_of(e)))
                    })
                    .collect();
                return Ok(Some(BacktrackMatch {
                    byte_start,
                    byte_end,
                    groups,
                }));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_at_and_unicode_case_ranges_work() {
        let re = BacktrackRegex::compile("(?=[a-z])[a-z]+", true, false, false, true).ok();
        let m = re.as_ref().and_then(|r| r.match_at("123ABC", 0, false));
        assert_eq!(m.map(|x| (x.byte_start, x.byte_end)), Some((3, 6)));

        let gr = BacktrackRegex::compile("(?=[α-ω])[α-ω]", true, false, false, true).ok();
        assert!(gr
            .as_ref()
            .and_then(|r| r.match_at("Ω", 0, false))
            .is_some());

        assert!(BacktrackRegex::compile("(?=a)a)", false, false, false, false).is_err());
        assert!(BacktrackRegex::compile("(?=a)\\k<missing>", false, false, false, false).is_err());
    }
}
