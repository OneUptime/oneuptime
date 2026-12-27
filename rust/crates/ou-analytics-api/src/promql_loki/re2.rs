//! Regular expressions as RE2 reads them. Prometheus, Loki and ClickHouse match with RE2, and
//! people bring the patterns they wrote for those. Rust's own syntax refuses some of them
//! (`{"level":"error"`, `[\w-.]+`) and takes others for something else (`\<`, `[a&&b]`, `\w`).

use std::mem;

use regex_syntax::hir::{
    Capture, Class, ClassUnicode, ClassUnicodeRange, Dot, Hir, HirKind, Look, Repetition,
};

/// How often a pattern may repeat a part: a repeat in another one counts as often as both together.
const MAX_REPEATS: u32 = 1_000;

/// How many groups and repeats may stand inside one another.
const MAX_HEIGHT: usize = 64;

/// About how much memory one part of a pattern takes until it is compiled.
const PART_BYTES: usize = 256;

/// What finding the other case of a character counts for.
const FOLDING_BYTES: usize = 4;

/// A class of characters: the first and the last of each of its ranges.
type Ranges = &'static [(char, char)];

const DIGITS: Ranges = &[('0', '9')];
const WORD_CHARACTERS: Ranges = &[('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z')];
/// What `\s` matches. `[:space:]` has the vertical tab too.
const SPACES: Ranges = &[('\t', '\n'), ('\x0C', '\r'), (' ', ' ')];

/// Why a text is not read as a pattern.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum PatternProblem {
    /// It is none. Ends the sentence that says so.
    NoPattern(String),
    /// It takes more memory than there is for it.
    TooLarge,
}

/// A regular expression that was read.
#[derive(Debug)]
pub(super) struct Re2Pattern {
    /// What it matches.
    pub(super) matches: Hir,
    /// The name of each of its groups, from the first one on. Several may have the same.
    pub(super) group_names: Vec<Option<String>>,
}

/// Reads `pattern`, and takes the memory it needs for that out of `bytes_left`.
pub(super) fn read_re2(
    pattern: &str,
    bytes_left: &mut usize,
) -> Result<Re2Pattern, PatternProblem> {
    let flags = Flags {
        ignore_case: false,
        multi_line: false,
        dot_all: true,
        ungreedy: false,
    };
    let mut reader = Reader {
        rest: pattern,
        flags,
        group: Group::new(None, flags),
        outer: Vec::new(),
        group_names: Vec::new(),
        after_repeat: false,
        no_posix_class: false,
        bytes_left,
    };
    while let Some(first) = reader.rest.chars().next() {
        reader.read_next(first)?;
    }
    if !reader.outer.is_empty() {
        return refused("a \"(\" in it is not closed");
    }
    Ok(Re2Pattern {
        matches: reader.group.finish().matches,
        group_names: reader.group_names,
    })
}

/// Whether `pattern` ends in a `\Q` without its `\E`.
pub(super) fn ends_in_a_quote(pattern: &str) -> bool {
    let mut rest = pattern;
    while let Some((_, escaped)) = rest.split_once('\\') {
        rest = match escaped.strip_prefix('Q') {
            Some(quoted) => match quoted.split_once("\\E") {
                Some((_, behind)) => behind,
                None => return true,
            },
            None => behind_first(escaped),
        };
    }
    false
}

fn refused<T>(reason: impl Into<String>) -> Result<T, PatternProblem> {
    Err(PatternProblem::NoPattern(reason.into()))
}

/// `text` without its first character.
fn behind_first(text: &str) -> &str {
    let mut characters = text.chars();
    characters.next();
    characters.as_str()
}

/// What `(?i)`, `(?m)`, `(?s)` and `(?U)` turn on.
#[derive(Debug, Clone, Copy)]
struct Flags {
    ignore_case: bool,
    multi_line: bool,
    dot_all: bool,
    ungreedy: bool,
}

/// What a repeat can be about.
enum Piece {
    /// Characters side by side. A repeat is about the last one.
    Text(String),
    Part(Part),
}

struct Part {
    matches: Hir,
    /// How often what is in it is repeated at most, by the counts in it.
    repeats: u32,
    /// How many groups and repeats stand inside one another in it.
    height: usize,
}

impl Part {
    fn flat(matches: Hir) -> Self {
        Self {
            matches,
            repeats: 1,
            height: 0,
        }
    }
}

/// A group, or the whole pattern, as far as it was read.
struct Group {
    /// Its number, if what it matches is kept.
    number: Option<u32>,
    /// The flags that count again behind it.
    flags_behind: Flags,
    /// What stands before the last bar.
    alternatives: Vec<Hir>,
    /// What stands behind it.
    pieces: Vec<Piece>,
    /// As in [`Part`], of all that stands before the last bar.
    repeats: u32,
    height: usize,
}

impl Group {
    fn new(number: Option<u32>, flags_behind: Flags) -> Self {
        Self {
            number,
            flags_behind,
            alternatives: Vec::new(),
            pieces: Vec::new(),
            repeats: 1,
            height: 0,
        }
    }

    fn end_alternative(&mut self) {
        let mut parts = Vec::with_capacity(self.pieces.len());
        for piece in mem::take(&mut self.pieces) {
            parts.push(match piece {
                Piece::Text(text) => Hir::literal(text.into_bytes()),
                Piece::Part(part) => {
                    self.repeats = self.repeats.max(part.repeats);
                    self.height = self.height.max(part.height);
                    part.matches
                }
            });
        }
        self.alternatives.push(Hir::concat(parts));
    }

    fn finish(mut self) -> Part {
        self.end_alternative();
        let mut matches = Hir::alternation(self.alternatives);
        if let Some(index) = self.number {
            matches = Hir::capture(Capture {
                index,
                name: None,
                sub: Box::new(matches),
            });
        }
        Part {
            matches,
            repeats: self.repeats,
            height: self.height,
        }
    }
}

/// How often `*`, `+`, `?` or `{2,5}` repeats something.
struct Repeat<'a> {
    written: &'a str,
    least: u32,
    /// No limit, if there is none.
    most: Option<u32>,
}

impl<'a> Repeat<'a> {
    /// The repeat `text` begins with. A `{` that does not count is a character like any other:
    /// `{"level"`, `{,5}`, `{01}`.
    fn at_start_of(text: &'a str) -> Option<Self> {
        let of_sign = |least, most| {
            Some(Self {
                written: &text[..1],
                least,
                most,
            })
        };
        match text.as_bytes().first() {
            Some(b'*') => return of_sign(0, None),
            Some(b'+') => return of_sign(1, None),
            Some(b'?') => return of_sign(0, Some(1)),
            _ => {}
        }
        let (least, behind) = read_count(text.strip_prefix('{')?)?;
        let (most, behind) = match behind.strip_prefix(',') {
            None => (Some(least), behind),
            Some(behind) if behind.starts_with('}') => (None, behind),
            Some(behind) => {
                let (most, behind) = read_count(behind)?;
                (Some(most), behind)
            }
        };
        let behind = behind.strip_prefix('}')?;
        Some(Self {
            written: &text[..text.len() - behind.len()],
            least,
            most,
        })
    }
}

/// The number `text` begins with, one without a needless zero, and what stands behind it.
fn read_count(text: &str) -> Option<(u32, &str)> {
    let end = text.find(|digit: char| !digit.is_ascii_digit());
    let (digits, behind) = text.split_at(end.unwrap_or(text.len()));
    if digits.is_empty() || (digits.len() > 1 && digits.starts_with('0')) {
        return None;
    }
    // One that does not fit is too large as it is.
    Some((digits.parse().unwrap_or(u32::MAX), behind))
}

struct Reader<'a> {
    /// What was not read yet.
    rest: &'a str,
    flags: Flags,
    /// The innermost group that is open, or the whole pattern.
    group: Group,
    /// The groups around it.
    outer: Vec<Group>,
    group_names: Vec<Option<String>>,
    /// Whether a repeat was read last.
    after_repeat: bool,
    /// Whether the rest is known to have no `:]`.
    no_posix_class: bool,
    bytes_left: &'a mut usize,
}

impl Reader<'_> {
    fn read_next(&mut self, first: char) -> Result<(), PatternProblem> {
        let after_repeat = mem::take(&mut self.after_repeat);
        if let Some(repeat) = Repeat::at_start_of(self.rest) {
            return self.read_repeat(&repeat, after_repeat);
        }
        let Flags {
            multi_line,
            dot_all,
            ..
        } = self.flags;
        let part = match first {
            '\\' => return self.read_escape(),
            '[' => return self.read_brackets(),
            '(' => return self.read_group_start(),
            ')' => return self.read_group_end(),
            '|' => {
                self.rest = &self.rest[1..];
                self.take_memory(PART_BYTES)?;
                self.group.end_alternative();
                return Ok(());
            }
            '.' if dot_all => Hir::dot(Dot::AnyChar),
            '.' => Hir::dot(Dot::AnyCharExceptLF),
            '^' if multi_line => Hir::look(Look::StartLF),
            '^' => Hir::look(Look::Start),
            '$' if multi_line => Hir::look(Look::EndLF),
            '$' => Hir::look(Look::End),
            _ => {
                self.rest = &self.rest[first.len_utf8()..];
                return self.add_character(first);
            }
        };
        self.rest = &self.rest[1..];
        self.add(part)
    }

    fn take_memory(&mut self, bytes: usize) -> Result<(), PatternProblem> {
        *self.bytes_left = self
            .bytes_left
            .checked_sub(bytes)
            .ok_or(PatternProblem::TooLarge)?;
        Ok(())
    }

    fn add(&mut self, matches: Hir) -> Result<(), PatternProblem> {
        self.take_memory(PART_BYTES)?;
        self.group.pieces.push(Piece::Part(Part::flat(matches)));
        Ok(())
    }

    fn add_class(&mut self, class: ClassUnicode) -> Result<(), PatternProblem> {
        self.take_memory(mem::size_of_val(class.ranges()))?;
        self.add(Hir::class(Class::Unicode(class)))
    }

    fn add_character(&mut self, character: char) -> Result<(), PatternProblem> {
        if self.flags.ignore_case {
            let either = self.with_other_cases(vec![ClassUnicodeRange::new(character, character)]);
            let either = either?;
            if either.literal().is_none() {
                return self.add_class(either);
            }
        }
        if let Some(Piece::Text(text)) = self.group.pieces.last_mut() {
            text.push(character);
            return Ok(());
        }
        self.take_memory(PART_BYTES)?;
        let text = Piece::Text(character.to_string());
        self.group.pieces.push(text);
        Ok(())
    }

    /// The characters of `ranges`, in both cases.
    fn with_other_cases(
        &mut self,
        ranges: Vec<ClassUnicodeRange>,
    ) -> Result<ClassUnicode, PatternProblem> {
        let mut class = ClassUnicode::new(ranges);
        let characters: usize = class.iter().map(ClassUnicodeRange::len).sum();
        self.take_memory(characters.saturating_mul(FOLDING_BYTES))?;
        class.case_fold_simple();
        Ok(class)
    }

    fn read_repeat(
        &mut self,
        repeat: &Repeat<'_>,
        after_repeat: bool,
    ) -> Result<(), PatternProblem> {
        let Repeat {
            written,
            least,
            most,
        } = *repeat;
        self.rest = &self.rest[written.len()..];
        if after_repeat {
            return refused(format!("\"{written}\" in it repeats a repeat"));
        }
        if most.is_some_and(|most| most < least) {
            return refused(format!("\"{written}\" in it asks for more than it allows"));
        }
        let part = match self.group.pieces.pop() {
            None => return refused(format!("\"{written}\" in it has nothing to repeat")),
            Some(Piece::Part(part)) => part,
            Some(Piece::Text(mut text)) => {
                let last = text.pop().map(String::from).unwrap_or_default();
                if !text.is_empty() {
                    self.group.pieces.push(Piece::Text(text));
                }
                Part::flat(Hir::literal(last.into_bytes()))
            }
        };
        let repeats = match most {
            Some(0) => 1,
            _ => part.repeats.saturating_mul(most.unwrap_or(least).max(1)),
        };
        if repeats > MAX_REPEATS {
            return refused(format!(
                "\"{written}\" in it repeats something more than {MAX_REPEATS} times"
            ));
        }
        let height = part.height + 1;
        check_height(height)?;
        let is_lazy = match self.rest.strip_prefix('?') {
            Some(behind) => {
                self.rest = behind;
                true
            }
            None => false,
        };
        self.take_memory(PART_BYTES)?;
        self.group.pieces.push(Piece::Part(Part {
            matches: Hir::repetition(Repetition {
                min: least,
                max: most,
                greedy: is_lazy == self.flags.ungreedy,
                sub: Box::new(part.matches),
            }),
            repeats,
            height,
        }));
        self.after_repeat = true;
        Ok(())
    }

    fn read_group_start(&mut self) -> Result<(), PatternProblem> {
        let Some(behind) = self.rest.strip_prefix("(?") else {
            self.rest = &self.rest[1..];
            return self.open_group(Some(None));
        };
        for look in ["=", "!", "<=", "<!"] {
            if behind.starts_with(look) {
                return refused(format!(
                    "it looks ahead or behind with \"(?{look}\", which RE2 does not do"
                ));
            }
        }
        let named = behind.strip_prefix("P<").or(behind.strip_prefix('<'));
        let Some(named) = named else {
            return self.read_flags();
        };
        let is_of_name = |letter: char| letter.is_ascii_alphanumeric() || letter == '_';
        match named.split_once('>') {
            Some((name, behind)) if !name.is_empty() && name.chars().all(is_of_name) => {
                self.rest = behind;
                self.open_group(Some(Some(name.to_string())))
            }
            _ => refused("a group's name in it is not made of letters, digits and _ up to a \">\""),
        }
    }

    /// `(?i)`, which counts to the end of its group, or the start of a `(?i: ... )`.
    fn read_flags(&mut self) -> Result<(), PatternProblem> {
        let mut flags = self.flags;
        let (mut turned_on, mut has_flag) = (true, false);
        for (place, letter) in self.rest.char_indices().skip(2) {
            match letter {
                'i' => flags.ignore_case = turned_on,
                'm' => flags.multi_line = turned_on,
                's' => flags.dot_all = turned_on,
                'U' => flags.ungreedy = turned_on,
                '-' if turned_on => {
                    (turned_on, has_flag) = (false, false);
                    continue;
                }
                ':' | ')' if turned_on || has_flag => {
                    self.rest = &self.rest[place + 1..];
                    if letter == ':' {
                        self.open_group(None)?;
                    }
                    self.flags = flags;
                    return Ok(());
                }
                _ => break,
            }
            has_flag = true;
        }
        let start: String = self.rest.chars().take(4).collect();
        refused(format!("no group begins with \"{start}\""))
    }

    /// Opens a group. What it matches is kept if it has a name or could have one.
    fn open_group(&mut self, kept: Option<Option<String>>) -> Result<(), PatternProblem> {
        check_height(self.outer.len() + 1)?;
        self.take_memory(PART_BYTES)?;
        let number = match kept {
            Some(name) => {
                self.group_names.push(name);
                let count = u32::try_from(self.group_names.len());
                Some(count.map_err(|_| PatternProblem::TooLarge)?)
            }
            None => None,
        };
        let around = mem::replace(&mut self.group, Group::new(number, self.flags));
        self.outer.push(around);
        Ok(())
    }

    fn read_group_end(&mut self) -> Result<(), PatternProblem> {
        self.rest = &self.rest[1..];
        let Some(around) = self.outer.pop() else {
            return refused("a \")\" in it closes nothing");
        };
        let group = mem::replace(&mut self.group, around);
        self.flags = group.flags_behind;
        let mut part = group.finish();
        part.height += 1;
        check_height(part.height)?;
        self.group.pieces.push(Piece::Part(part));
        Ok(())
    }

    /// An escape outside of brackets.
    fn read_escape(&mut self) -> Result<(), PatternProblem> {
        let escaped = &self.rest[1..];
        let look = match escaped.chars().next() {
            Some('A') => Look::Start,
            Some('z') => Look::End,
            Some('b') => Look::WordAscii,
            Some('B') => Look::WordAsciiNegate,
            Some('Q') => return self.read_quoted(&escaped[1..]),
            _ => {
                if let Some(class) = self.read_named_class()? {
                    return self.add_class(class);
                }
                let code = self.read_escaped_character()?;
                return match char::from_u32(code) {
                    Some(character) => self.add_character(character),
                    // Half a character, which no text has.
                    None => self.add(Hir::fail()),
                };
            }
        };
        self.rest = &escaped[1..];
        self.add(Hir::look(look))
    }

    /// What stands between `\Q` and `\E`, or to the end: every character is itself.
    fn read_quoted(&mut self, quoted: &str) -> Result<(), PatternProblem> {
        let (text, _) = quoted.split_once("\\E").unwrap_or((quoted, ""));
        let read = "\\Q".len() + text.len();
        for character in text.chars() {
            self.add_character(character)?;
        }
        let behind = &self.rest[read..];
        self.rest = behind.strip_prefix("\\E").unwrap_or(behind);
        Ok(())
    }

    /// The code of the one character the escape at the start of the rest stands for.
    fn read_escaped_character(&mut self) -> Result<u32, PatternProblem> {
        let escaped = &self.rest[1..];
        let Some(letter) = escaped.chars().next() else {
            return refused("it ends with a \"\\\"");
        };
        let is_octal = |digit: &u8| (b'0'..=b'7').contains(digit);
        let octal = escaped.bytes().take(3).take_while(is_octal).count();
        let read = match letter {
            // One digit alone, but the 0, refers back to a group.
            '0'..='7' if letter == '0' || octal > 1 => {
                let code = u32::from_str_radix(&escaped[..octal], 8).ok();
                code.map(|code| (code, &escaped[octal..]))
            }
            'x' => read_hex(&escaped[1..]),
            'a' => Some((0x07, &escaped[1..])),
            'f' => Some((0x0C, &escaped[1..])),
            'n' => Some((0x0A, &escaped[1..])),
            'r' => Some((0x0D, &escaped[1..])),
            't' => Some((0x09, &escaped[1..])),
            'v' => Some((0x0B, &escaped[1..])),
            _ if letter.is_ascii() && !letter.is_ascii_alphanumeric() => {
                Some((u32::from(letter), &escaped[1..]))
            }
            _ => None,
        };
        let Some((code, behind)) = read else {
            return refused(format!("\"\\{letter}\" in it is no escape that RE2 reads"));
        };
        self.rest = behind;
        Ok(code)
    }

    /// `[ ... ]`
    fn read_brackets(&mut self) -> Result<(), PatternProblem> {
        self.rest = &self.rest[1..];
        let is_negated = match self.rest.strip_prefix('^') {
            Some(behind) => {
                self.rest = behind;
                true
            }
            None => false,
        };
        // Those of classes with a name, and those written out.
        let (mut named, mut written) = (Vec::new(), Vec::new());
        let mut is_first = true;
        loop {
            if !is_first {
                if let Some(behind) = self.rest.strip_prefix(']') {
                    self.rest = behind;
                    break;
                }
            }
            is_first = false;
            if let Some(class) = self.read_posix_class()? {
                named.extend_from_slice(class.ranges());
                continue;
            }
            if let Some(class) = self.read_named_class()? {
                named.extend_from_slice(class.ranges());
                continue;
            }
            let start = self.rest;
            let first = self.read_character_in_brackets()?;
            let mut last = first;
            // A dash at the end is one.
            let behind = self.rest.strip_prefix('-');
            if let Some(behind) = behind.filter(|behind| !behind.starts_with(']')) {
                self.rest = behind;
                last = self.read_character_in_brackets()?;
                if last < first {
                    let range = &start[..start.len() - self.rest.len()];
                    return refused(format!("the range \"{range}\" in it ends before it begins"));
                }
            }
            // Half a character is none.
            let first = char::from_u32(first).unwrap_or('\u{E000}');
            let last = char::from_u32(last).unwrap_or('\u{D7FF}');
            if first <= last {
                written.push(ClassUnicodeRange::new(first, last));
            }
        }
        let mut class = if self.flags.ignore_case {
            self.with_other_cases(written)?
        } else {
            ClassUnicode::new(written)
        };
        class.union(&ClassUnicode::new(named));
        if is_negated {
            class.negate();
        }
        self.add_class(class)
    }

    fn read_character_in_brackets(&mut self) -> Result<u32, PatternProblem> {
        let Some(first) = self.rest.chars().next() else {
            return refused("a \"[\" in it is not closed");
        };
        if first == '\\' {
            return self.read_escaped_character();
        }
        self.rest = &self.rest[first.len_utf8()..];
        Ok(u32::from(first))
    }

    /// `[:digit:]` or `[:^digit:]`, if the rest of the brackets begins with one.
    fn read_posix_class(&mut self) -> Result<Option<ClassUnicode>, PatternProblem> {
        let named = self.rest.strip_prefix("[:");
        let Some(named) = named.filter(|_| !self.no_posix_class) else {
            return Ok(None);
        };
        let Some((name, behind)) = named.split_once(":]") else {
            self.no_posix_class = true;
            return Ok(None);
        };
        let opposite_of = name.strip_prefix('^');
        let Some(ranges) = posix_class(opposite_of.unwrap_or(name)) else {
            return refused(format!("\"[:{name}:]\" in it names no class of characters"));
        };
        self.rest = behind;
        self.class(ranges, opposite_of.is_some()).map(Some)
    }

    /// `\d`, `\s`, `\w`, `\pL`, `\p{Greek}` or the opposite of one, if the rest begins with it.
    fn read_named_class(&mut self) -> Result<Option<ClassUnicode>, PatternProblem> {
        let escaped = self.rest.strip_prefix('\\');
        let Some(letter) = escaped.and_then(|escaped| escaped.chars().next()) else {
            return Ok(None);
        };
        let ranges = match letter.to_ascii_lowercase() {
            'd' => DIGITS,
            's' => SPACES,
            'w' => WORD_CHARACTERS,
            'p' => return self.read_unicode_class(letter == 'P').map(Some),
            _ => return Ok(None),
        };
        self.rest = &self.rest[2..];
        self.class(ranges, letter.is_ascii_uppercase()).map(Some)
    }

    fn class(&mut self, ranges: Ranges, is_negated: bool) -> Result<ClassUnicode, PatternProblem> {
        let ranges = ranges.iter();
        let ranges = ranges.map(|(first, last)| ClassUnicodeRange::new(*first, *last));
        self.class_in_flags(ranges.collect(), is_negated)
    }

    /// A class with a name as the flags have it, or its opposite.
    fn class_in_flags(
        &mut self,
        ranges: Vec<ClassUnicodeRange>,
        is_negated: bool,
    ) -> Result<ClassUnicode, PatternProblem> {
        self.take_memory(mem::size_of_val(ranges.as_slice()))?;
        let mut class = if self.flags.ignore_case {
            self.with_other_cases(ranges)?
        } else {
            ClassUnicode::new(ranges)
        };
        if is_negated {
            class.negate();
        }
        Ok(class)
    }

    fn read_unicode_class(&mut self, is_opposite: bool) -> Result<ClassUnicode, PatternProblem> {
        let start = self.rest;
        let named = &start[2..];
        let read = match named.strip_prefix('{') {
            Some(named) => named.split_once('}'),
            None => {
                let behind = behind_first(named);
                Some((&named[..named.len() - behind.len()], behind))
            }
        };
        let (name, behind) = read.unwrap_or((named, ""));
        let opposite_of = name.strip_prefix('^');
        let Some(class) = read.and_then(|_| unicode_class(opposite_of.unwrap_or(name))) else {
            let written = &start[..start.len() - behind.len()];
            return refused(format!("\"{written}\" in it names no class of characters"));
        };
        self.rest = behind;
        let ranges = class.ranges().to_vec();
        self.class_in_flags(ranges, is_opposite != opposite_of.is_some())
    }
}

fn check_height(height: usize) -> Result<(), PatternProblem> {
    if height > MAX_HEIGHT {
        return refused(format!(
            "more than {MAX_HEIGHT} groups and repeats in it stand inside one another"
        ));
    }
    Ok(())
}

/// The code `41` or `{1F600}` stands for, and what comes behind it.
fn read_hex(text: &str) -> Option<(u32, &str)> {
    let (digits, behind) = match text.strip_prefix('{') {
        Some(text) => text.split_once('}')?,
        None => text.split_at_checked(2)?,
    };
    if !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let code = u32::from_str_radix(digits, 16).ok()?;
    (code <= u32::from(char::MAX)).then_some((code, behind))
}

/// The characters of the class called `name` in `[:digit:]`.
fn posix_class(name: &str) -> Option<Ranges> {
    Some(match name {
        "alnum" => &[('0', '9'), ('A', 'Z'), ('a', 'z')],
        "alpha" => &[('A', 'Z'), ('a', 'z')],
        "ascii" => &[('\0', '\x7F')],
        "blank" => &[('\t', '\t'), (' ', ' ')],
        "cntrl" => &[('\0', '\x1F'), ('\x7F', '\x7F')],
        "digit" => DIGITS,
        "graph" => &[('!', '~')],
        "lower" => &[('a', 'z')],
        "print" => &[(' ', '~')],
        "punct" => &[('!', '/'), (':', '@'), ('[', '`'), ('{', '~')],
        "space" => &[('\t', '\r'), (' ', ' ')],
        "upper" => &[('A', 'Z')],
        "word" => WORD_CHARACTERS,
        "xdigit" => &[('0', '9'), ('A', 'F'), ('a', 'f')],
        _ => return None,
    })
}

/// A general category (`L`, `Lu`) or a script (`Greek`), by the name Unicode's tables have for it.
fn unicode_class(name: &str) -> Option<ClassUnicode> {
    let is_category = matches!(name.as_bytes(), [b'A'..=b'Z'] | [b'A'..=b'Z', b'a'..=b'z']);
    let read = match name {
        "Any" => r"[\x00-\x{10FFFF}]".to_string(),
        // Without what is not assigned.
        "C" => r"[\p{Cc}\p{Cf}\p{Co}]".to_string(),
        "Cn" => return None,
        // Halves of characters, which no text has.
        "Cs" => return Some(ClassUnicode::empty()),
        "Yi" => r"\p{sc=Yi}".to_string(),
        _ if is_category => format!(r"\p{{gc={name}}}"),
        _ if is_script_name(name) => format!(r"\p{{sc={name}}}"),
        _ => return None,
    };
    let read = regex_syntax::parse(&read).ok()?;
    match read.kind() {
        HirKind::Class(Class::Unicode(class)) => Some(class.clone()),
        // A class of one character.
        HirKind::Literal(only) => {
            let only = std::str::from_utf8(&only.0).ok()?.chars();
            let ranges = only.map(|only| ClassUnicodeRange::new(only, only));
            Some(ClassUnicode::new(ranges))
        }
        _ => None,
    }
}

/// Whether `name` is written as the name of a script (`Greek`, `Old_Italic`), and not in small
/// letters or as its code of four letters (`Grek`).
fn is_script_name(name: &str) -> bool {
    const NAMES_OF_FOUR: [&str; 7] = ["Ahom", "Cham", "Kawi", "Lisu", "Miao", "Thai", "Toto"];
    let is_word = |word: &str| {
        let behind = word.strip_prefix(|first: char| first.is_ascii_uppercase());
        behind.is_some_and(|behind| behind.bytes().all(|letter| letter.is_ascii_lowercase()))
    };
    name == "SignWriting"
        || (name.split('_').all(is_word) && (name.len() != 4 || NAMES_OF_FOUR.contains(&name)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex_automata::meta::Regex;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn read(pattern: &str) -> Result<Re2Pattern, PatternProblem> {
        let mut bytes_left = 32 * 1024 * 1024;
        read_re2(pattern, &mut bytes_left)
    }

    /// The first part of `text` that `pattern` matches.
    fn found<'a>(
        pattern: &str,
        text: &'a str,
    ) -> Result<Option<&'a str>, Box<dyn std::error::Error>> {
        let read = read(pattern).map_err(|problem| format!("{pattern}: {problem:?}"))?;
        let compiled = Regex::builder().build_from_hir(&read.matches)?;
        Ok(compiled.find(text).map(|found| &text[found.range()]))
    }

    #[test]
    fn what_rust_reads_otherwise_is_read_as_re2_reads_it() -> TestResult {
        for (pattern, text, expected) in [
            // A brace that does not count is one.
            (
                r#"{"level":"error""#,
                r#"a {"level":"error"}"#,
                r#"{"level":"error""#,
            ),
            ("a{,2}", "aa{,2}", "a{,2}"),
            ("x{01}", "xx{01}", "x{01}"),
            ("a{2}", "aa{2}", "aa"),
            // A dash, a bracket and what joins sets elsewhere are characters in brackets.
            (r"[\w-.]+", "(web-1.eu)", "web-1.eu"),
            (r"[a\d-z]+", "y7-z", "7-z"),
            ("[^[]+", "[a[b", "a"),
            ("[[]", "a[", "["),
            ("[]a]+", "b]a", "]a"),
            ("[^]a]+", "]ba", "b"),
            ("[+--]+", "a+,-.", "+,-"),
            ("[a&&b]+", "c&ab", "&ab"),
            ("[~~^]+", "a^~", "^~"),
            ("[[:digit]+", "e:1t[", ":"),
            // Classes are those of ASCII.
            (r"\w+", "caf\u{e9}", "caf"),
            (r"\d+", "\u{663}4", "4"),
            (r"[^\s]+", "\u{a0}\u{b}", "\u{a0}\u{b}"),
            (r"[[:space:]]", "a\u{b}", "\u{b}"),
            (r"e\b.", "caf\u{e9} e\u{e9}", "e\u{e9}"),
            (r"[[:alpha:][:^ascii:]]+", "1a\u{e9}1", "a\u{e9}"),
            (r"\pL+", "1a\u{e9}1", "a\u{e9}"),
            (r"\p{^Greek}\p{Greek}", "\u{3b1}a\u{3b2}", "a\u{3b2}"),
            (r"[\p{Lu}\p{Zl}]+", "a\u{c9}\u{2028}", "\u{c9}\u{2028}"),
            (
                r"\p{Yi}\p{Old_Italic}",
                "\u{a000}\u{10300}",
                "\u{a000}\u{10300}",
            ),
            // Escapes.
            (r"\<\w+\>", "a <b>", "<b>"),
            (r"\Qa.b*\E+", "a.b a.b**", "a.b**"),
            (r"\Q(a", "((a", "(a"),
            (r"\101\x42\x{43}\/\_", "ABC/_", "ABC/_"),
            ("(?P<1st>a)(?<1st>b)", "aab", "ab"),
        ] {
            assert_eq!(found(pattern, text)?, Some(expected), "{pattern}");
        }
        // What no text has.
        for pattern in [
            r"\x{D800}",
            r"[\x{D800}-\x{DFFF}]",
            r"[^\x00-\x{10FFFF}]",
            r"\p{Cs}",
        ] {
            assert_eq!(found(pattern, "a\u{fffd}")?, None, "{pattern}");
        }
        Ok(())
    }

    #[test]
    fn a_flag_counts_to_the_end_of_its_group() -> TestResult {
        for (pattern, text, expected) in [
            (r"a(?i)b|c", "C", Some("C")),
            (r"a(?i)b|c", "Ab", None),
            (r"(?:a(?i)b)c", "aBC", None),
            (r"(?:a(?i)b)c", "aBc", Some("aBc")),
            (r"(?i:k)s", "\u{212a}s", Some("\u{212a}s")),
            (r"(?i)[^k]", "K\u{212a}k", None),
            (r"(?i)\W", "\u{17f}\u{212a}", None),
            (r"(?i)a(?-i)b", "Ab", Some("Ab")),
            ("a.b", "a\nb", Some("a\nb")),
            ("(?-s)a.b", "a\nb", None),
            ("(?m)^b$", "a\nb\nc", Some("b")),
            ("^b$", "a\nb\nc", None),
            (r"(?m)\Ab|c\z", "a\nb\nc", Some("c")),
            ("(?U)a+", "aaa", Some("a")),
            ("(?U)a+?", "aaa", Some("aaa")),
            ("a+?", "aaa", Some("a")),
            // It does not come between a part and its repeat, only between two repeats.
            ("ba(?i)*", "baa", Some("baa")),
            ("ba*(?i)*", "baa", Some("baa")),
        ] {
            assert_eq!(found(pattern, text)?, expected, "{pattern} in {text:?}");
        }
        Ok(())
    }

    #[test]
    fn what_re2_refuses_is_refused_with_the_reason() -> TestResult {
        for (pattern, expected) in [
            ("(a", "a \"(\" in it is not closed"),
            ("a)", "a \")\" in it closes nothing"),
            ("[a", "a \"[\" in it is not closed"),
            ("[]", "a \"[\" in it is not closed"),
            ("a**", "\"*\" in it repeats a repeat"),
            ("a{2}{3}", "\"{3}\" in it repeats a repeat"),
            ("+a", "\"+\" in it has nothing to repeat"),
            ("(|*)", "\"*\" in it has nothing to repeat"),
            ("a{3,2}", "\"{3,2}\" in it asks for more than it allows"),
            (
                "a{1001}",
                "\"{1001}\" in it repeats something more than 1000 times",
            ),
            (
                "(a{100}b){11,}",
                "\"{11,}\" in it repeats something more than 1000 times",
            ),
            ("[b-a]", "the range \"b-a\" in it ends before it begins"),
            (r"[a-\d]", "\"\\d\" in it is no escape that RE2 reads"),
            (r"(a)\1", "\"\\1\" in it is no escape that RE2 reads"),
            (r"\e", "\"\\e\" in it is no escape that RE2 reads"),
            (r"\x{110000}", "\"\\x\" in it is no escape that RE2 reads"),
            (r"a\", "it ends with a \"\\\""),
            (
                "(?!a)",
                "it looks ahead or behind with \"(?!\", which RE2 does not do",
            ),
            (
                "(?<=a)",
                "it looks ahead or behind with \"(?<=\", which RE2 does not do",
            ),
            ("(?x)a", "no group begins with \"(?x)\""),
            ("(?i-)a", "no group begins with \"(?i-\""),
            (
                "(?P<a b>c)",
                "a group's name in it is not made of letters, digits and _ up to a \">\"",
            ),
            (
                "[[:name:]]",
                "\"[:name:]\" in it names no class of characters",
            ),
            (
                r"\p{Grek}",
                "\"\\p{Grek}\" in it names no class of characters",
            ),
            (
                r"\p{greek}",
                "\"\\p{greek}\" in it names no class of characters",
            ),
            (r"\pX", "\"\\pX\" in it names no class of characters"),
            (r"\p{L", "\"\\p{L\" in it names no class of characters"),
        ] {
            let refusal = read(pattern).err();
            let expected = PatternProblem::NoPattern(expected.to_string());
            assert_eq!(refusal, Some(expected), "{pattern}");
        }
        for pattern in [
            "(a{100}){10}",
            "(?:a{1000}|b){1,1}",
            "a{0}{,2}",
            "(a{1000}){0}b{1000}",
        ] {
            read(pattern).map_err(|problem| format!("{pattern}: {problem:?}"))?;
        }
        Ok(())
    }

    #[test]
    fn a_pattern_is_read_within_its_memory_and_no_higher_than_it_can_be_compiled() -> TestResult {
        for pattern in [
            r"(?i)[\x00-\x{10FFFF}]".repeat(20),
            r"\pL".repeat(10_000),
            "[ab]".repeat(200_000),
            "|".repeat(200_000),
        ] {
            let refusal = read(&pattern).err();
            assert_eq!(refusal, Some(PatternProblem::TooLarge), "{}", &pattern[..4]);
        }

        let groups = |height: usize| format!("{}a{}", "(".repeat(height), ")".repeat(height));
        let repeats = |height: usize| format!("a{}", "(?i)*".repeat(height));
        let too_high = "more than 64 groups and repeats in it stand inside one another";
        for (written, is_read) in [
            (groups(64), true),
            (groups(65), false),
            (repeats(64), true),
            (repeats(65), false),
            (format!("{}*", groups(64)), false),
        ] {
            let refusal = read(&written).err();
            let expected = PatternProblem::NoPattern(too_high.to_string());
            assert_eq!(refusal, (!is_read).then_some(expected), "{written}");
        }

        // Every one of these begins what could be the name of a class, and none ends one.
        let brackets = format!("[{}a]", "[:".repeat(200_000));
        read(&brackets).map_err(|problem| format!("{problem:?}"))?;
        // The names of thousands of pods, in both cases.
        let pods: Vec<String> = (0..4_000)
            .map(|pod| format!("checkout-7d9f8c-{pod}"))
            .collect();
        let read = read(&format!("(?i){}", pods.join("|")));
        read.map_err(|problem| format!("{problem:?}"))?;
        Ok(())
    }

    #[test]
    fn an_open_quote_is_told_from_a_closed_one() {
        for (pattern, is_open) in [
            (r"\Qa.b", true),
            (r"\Qa.b\E", false),
            (r"\Qa\Eb\Q", true),
            (r"\\Qa", false),
            (r"\\\Qa", true),
            (r"\Qa\\E", false),
            (r"a\é\Qb", true),
            ("a\\", false),
        ] {
            assert_eq!(ends_in_a_quote(pattern), is_open, "{pattern}");
        }
    }

    #[test]
    fn posix_character_classes_match_and_reject_unknown_names() -> TestResult {
        for name in [
            "alnum", "alpha", "ascii", "blank", "cntrl", "digit", "graph", "lower", "print",
            "punct", "space", "upper", "word", "xdigit",
        ] {
            read(&format!("[[:{name}:]]")).map_err(|problem| format!("[:{name}:]: {problem:?}"))?;
            read(&format!("[[:^{name}:]]"))
                .map_err(|problem| format!("[:^{name}:]: {problem:?}"))?;
        }
        read("(?i)[[:lower:]]").map_err(|problem| format!("case-insensitive: {problem:?}"))?;
        let unknown = read("[[:bogus:]]").err();
        assert_eq!(
            unknown,
            Some(PatternProblem::NoPattern(
                "\"[:bogus:]\" in it names no class of characters".to_string()
            ))
        );
        Ok(())
    }
}
