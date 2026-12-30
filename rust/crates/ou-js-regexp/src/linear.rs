//! A pattern with look-aheads and look-behinds, run in time that grows with the text alone.
//!
//! Trying one way through a pattern after the other, as JavaScript's own engines do, can take a
//! time that grows many times faster than the text: `(?=.*\d)[a-z\d]{8,}` reads it again from
//! every position a match could start at. What reads people's telemetry with their own patterns
//! has no time for that, so the pattern is run here as Node's `LinearRegExp` ran it, every way
//! through it at once:
//!
//! - Where a look-around holds is worked out for the whole text first, in one reading each; a
//!   look-ahead's body is read backwards, from the text's end.
//! - Where a match can start is one reading of the whole pattern backwards.
//! - From such a start the ways are kept in the order a backtracking engine tries them, so the
//!   match is the one JavaScript finds.
//!
//! A pattern that refers back to a group, or takes more than [`MAX_STEPS`] steps, cannot be run
//! this way.

use crate::automaton::Automaton;
use crate::backtrack::{is_ascii_word, is_line_terminator, AnchorKind, Flags, Node};
use crate::visits::Visits;
use crate::MatchGroups;
use crate::PatternError;
use regex_automata::nfa::thompson::WhichCaptures;
use regex_automata::Input;
use regex_syntax::hir::{Class, ClassUnicode, ClassUnicodeRange, Hir, Look as HirLook, Repetition};
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

/// How many steps a pattern may compile to: what a Grok pattern may, those people write that may
/// be the longest (`MAX_GROK_STEPS`).
const MAX_STEPS: usize = 20_000;
/// How many a pattern may whose match is only read where it is known to start: those that
/// `regex-automata` finds.
const MAX_STEPS_OF_A_READER: usize = 200_000;
/// How many parts of a pattern compiling it may visit for each step it may have: a part such as
/// `(?:)` makes no step, and a count repeats it.
const VISITED_PARTS_PER_STEP: usize = 10;
/// How many different look-arounds a pattern may hold (`MAX_LOOKAROUNDS`).
const MAX_LOOKAROUNDS: usize = 32;
/// How deep repeats of what can match nothing may sit in one another
/// (`MAX_EMPTY_REPEAT_NESTING`).
const MAX_EMPTY_REPEAT_NESTING: usize = 8;
/// How many slots of a way are copied in the time of a visit.
const SLOTS_PER_VISIT: usize = 16;
/// How many slots the ways through a pattern may have together (8 MB).
const MAX_SLOTS: usize = 1024 * 1024;
/// How many of the look-arounds every match passes are looked for before a text is read.
const MAX_REQUIRED: usize = 4;
/// A slot no group and no repetition has written.
const NOT_SET: usize = usize::MAX;

/// What one step of a pattern does: it reads a character, or goes on without reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Reads a character the atom of this number matches.
    Read(usize),
    /// The end of the pattern.
    Match,
    Jump(usize),
    /// On to both, the first one preferred.
    Split(usize, usize),
    /// Remembers the position, as where a group starts or ends.
    Save(usize),
    /// Forgets the slots from the first to the last of these, as each repetition forgets what its
    /// groups captured.
    Forget(usize, usize),
    /// Remembers where a repetition starts that fails when it reads nothing.
    RepetitionStarts(usize),
    /// Fails when that repetition has read nothing.
    RepetitionHasRead(usize),
    /// `^`, `$`, `\b` or `\B`, with the `m` flag or without it.
    Assert(AnchorKind, bool),
    /// Goes on where the look-around of this number holds, or where it does not.
    Look {
        index: usize,
        holds: bool,
    },
}

/// A pattern, or a look-around's body, as steps.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Program {
    steps: Vec<Step>,
    /// Two for each group, the whole match the first of them, then one for each repetition that
    /// remembers where it starts.
    slots: usize,
    /// Which of `scopes` each step is in.
    scope_of: Vec<usize>,
    /// The repetitions around a step that must read something, outermost first. Two ways at one
    /// step are the same way only when the same of them have read nothing yet.
    scopes: Vec<Vec<usize>>,
    /// What a match can start with; none when it can be empty.
    first: Option<First>,
}

/// The characters a match can start with: the ASCII ones, and whether others can.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct First {
    ascii: u128,
    others: bool,
}

impl First {
    /// Those that `atom` reads too.
    pub(crate) fn add(&mut self, atom: &Atom) {
        self.ascii |= atom.ascii;
        self.others |= atom.others != Others::No;
    }

    pub(crate) fn add_character(&mut self, c: char) {
        if c.is_ascii() {
            self.ascii |= 1 << u32::from(c);
        } else {
            self.others = true;
        }
    }

    pub(crate) fn join(&mut self, other: Self) {
        self.ascii |= other.ascii;
        self.others |= other.others;
    }

    /// Whether `atom` reads some of them too, as far as is easily said.
    pub(crate) fn shares(self, atom: &Atom) -> bool {
        self.ascii & atom.ascii != 0 || (self.others && atom.others != Others::No)
    }

    pub(crate) fn holds(self, c: char) -> bool {
        if c.is_ascii() {
            is_in(self.ascii, c)
        } else {
            self.others
        }
    }
}

fn is_in(ascii: u128, c: char) -> bool {
    (ascii >> u32::from(c)) & 1 == 1
}

/// What a part of a pattern that reads one character matches.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Atom {
    ascii: u128,
    others: Others,
}

/// The characters outside ASCII an atom matches.
#[derive(Debug, Clone, PartialEq)]
enum Others {
    No,
    All,
    /// Those this part matches, with these flags and with the `u` flag or without it.
    Of(Node, Flags, bool),
}

impl Atom {
    pub(crate) fn of(node: &Node, flags: Flags, unicode: bool) -> Self {
        let ascii = match node {
            Node::Literal(c) if c.is_ascii() && flags.ignore_case => {
                (1 << u32::from(c.to_ascii_lowercase())) | (1 << u32::from(c.to_ascii_uppercase()))
            }
            Node::Literal(c) if c.is_ascii() => 1 << u32::from(*c),
            _ => (0..128u8)
                .filter(|byte| node.reads(char::from(*byte), flags, unicode))
                .fold(0, |set, byte| set | (1 << byte)),
        };
        let some = || Others::Of(node.clone(), flags, unicode);
        let others = match node {
            Node::CharClass(class) => match class.has_others_than_ascii() {
                Some(true) => Others::All,
                Some(false) => Others::No,
                None => some(),
            },
            // With `u`, an ASCII letter can have another case outside ASCII.
            Node::Literal(c) if c.is_ascii() && !(flags.ignore_case && unicode) => Others::No,
            Node::Dot if flags.dot_all => Others::All,
            _ => some(),
        };
        Self { ascii, others }
    }

    pub(crate) fn reads(&self, c: char) -> bool {
        if c.is_ascii() {
            return is_in(self.ascii, c);
        }
        match &self.others {
            Others::No => false,
            Others::All => true,
            Others::Of(node, flags, unicode) => node.reads(c, *flags, *unicode),
        }
    }

    /// Reads up to `most` characters it matches from `place` on, `backwards` or not: where the last
    /// one ends, and how many they are.
    pub(crate) fn read_many(
        &self,
        text: &str,
        place: usize,
        most: usize,
        backwards: bool,
    ) -> (usize, usize) {
        let bytes = text.as_bytes();
        let (low, high) = (self.ascii as u64, (self.ascii >> 64) as u64);
        let is_read = |byte: u8| {
            let word = if byte < 64 { low } else { high };
            (word >> (byte % 64)) & 1 == 1
        };
        let (mut at, mut count) = (place, 0);
        while count < most {
            let byte = match backwards {
                true => at.checked_sub(1).and_then(|before| bytes.get(before)),
                false => bytes.get(at),
            };
            let length = match byte {
                Some(byte) if byte.is_ascii() => usize::from(is_read(*byte)),
                _ => {
                    let beside = match backwards {
                        true => char_before(text, at),
                        false => char_after(text, at),
                    };
                    beside.filter(|c| self.reads(*c)).map_or(0, char::len_utf8)
                }
            };
            if length == 0 {
                break;
            }
            at = if backwards { at - length } else { at + length };
            count += 1;
        }
        (at, count)
    }

    /// The characters it matches, and perhaps more of those outside ASCII.
    fn outline(&self) -> Hir {
        let mut ranges: Vec<ClassUnicodeRange> = (0..128u8)
            .map(char::from)
            .filter(|c| is_in(self.ascii, *c))
            .map(|c| ClassUnicodeRange::new(c, c))
            .collect();
        if self.others != Others::No {
            ranges.push(ClassUnicodeRange::new('\u{80}', char::MAX));
        }
        Hir::class(Class::Unicode(ClassUnicode::new(ranges)))
    }
}

/// How a look-around is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Look {
    /// It reads one character at most: whether the one ahead or behind is any of these, or any
    /// of these assertions holds.
    Beside {
        behind: bool,
        atoms: Vec<usize>,
        assertions: Vec<(AnchorKind, bool)>,
    },
    /// A look-behind's body as it is written, or a look-ahead's backwards: one reading of the
    /// text says at which positions it holds.
    Read { behind: bool, program: Program },
}

/// A pattern as steps, ready to be read from where a match starts.
#[derive(Debug)]
pub(crate) struct LinearReader {
    main: Program,
    groups: usize,
    /// Every look-around, those inside another one before it.
    looks: Vec<Look>,
    atoms: Vec<Atom>,
}

/// A pattern as steps, ready to be looked for in a text.
#[derive(Debug)]
pub(crate) struct LinearRegex {
    reader: LinearReader,
    /// The pattern backwards: read from a text's end, it says where matches start.
    reversed: Program,
    /// The pattern without its look-arounds, which matches wherever the pattern does.
    outline: Option<Automaton>,
    /// The bodies of look-arounds every match passes: a text without one of them has no match.
    required: Vec<Automaton>,
}

impl LinearReader {
    /// The pattern `root`, which has so many `groups`, as steps; none when it cannot be run this
    /// way.
    pub(crate) fn compile(root: &Node, groups: usize, flags: Flags, unicode: bool) -> Option<Self> {
        let mut compiler = Compiler::new(unicode, MAX_STEPS_OF_A_READER);
        let main = compiler.program(root, flags, Reading::Match { groups })?;
        Some(compiler.reader(main, groups))
    }

    /// The match that starts at `start`.
    pub(crate) fn match_at(
        &self,
        text: &str,
        start: usize,
        visits: &mut Visits,
    ) -> Result<Option<MatchGroups>, PatternError> {
        let held = self.held(text, visits)?;
        let mut found = vec![None; self.groups + 1];
        // Very many groups are read some at a time.
        let (mut read, mut at_once) = (0, self.groups);
        loop {
            let groups = read..self.groups.min(read + at_once);
            let mut machine = Machine::new(self, groups.clone());
            match machine.run(text, start, &held, visits) {
                Ok(Some((end, slots))) => {
                    found[0] = Some((start, end));
                    read_groups(&slots, &mut found[groups.start + 1..=groups.end]);
                    read = groups.end;
                    if read == self.groups {
                        return Ok(Some(found));
                    }
                }
                Ok(None) => return Ok(None),
                Err(Stopped::TooManySlots) if at_once > 1 => at_once = at_once.div_ceil(2),
                Err(stopped) => return Err(stopped.into()),
            }
        }
    }

    /// Where in the text each look-around holds that is read for the whole text at once.
    fn held(&self, text: &str, visits: &mut Visits) -> Result<Vec<Positions>, PatternError> {
        let mut held = Vec::with_capacity(self.looks.len());
        for look in &self.looks {
            held.push(match look {
                Look::Beside { .. } => Positions::default(),
                Look::Read { behind, program } => {
                    let end = if *behind { text.len() } else { 0 };
                    self.read(program, text, (*behind, end), &held, visits)?
                }
            });
        }
        Ok(held)
    }

    /// Whether the look-around of this number holds at `position`.
    fn holds(&self, index: usize, text: &str, position: usize, held: &[Positions]) -> bool {
        match &self.looks[index] {
            Look::Beside {
                behind,
                atoms,
                assertions,
            } => {
                let beside = if *behind {
                    char_before(text, position)
                } else {
                    char_after(text, position)
                };
                beside.is_some_and(|c| atoms.iter().any(|atom| self.atoms[*atom].reads(c)))
                    || assertions
                        .iter()
                        .any(|(kind, multiline)| assertion_holds(*kind, *multiline, text, position))
            }
            Look::Read { .. } => held[index].has(position),
        }
    }

    /// Reads the text once, forwards from its start or backwards from its end, as far as `end`,
    /// with a new way through `program` starting at every position: where some way reaches the
    /// program's end.
    fn read(
        &self,
        program: &Program,
        text: &str,
        (forwards, end): (bool, usize),
        held: &[Positions],
        visits: &mut Visits,
    ) -> Result<Positions, PatternError> {
        let ahead = |position: usize| match forwards {
            true => char_after(text, position),
            false => char_before(text, position),
        };
        let after = |position: usize, c: char| match forwards {
            true => position + c.len_utf8(),
            false => position - c.len_utf8(),
        };
        let mut reached = Positions::of(text);
        let mut marks = vec![0usize; program.steps.len()];
        let mut mark = 0;
        let mut ways: Vec<usize> = Vec::new();
        let mut reads: Vec<(usize, usize)> = Vec::new();
        let mut position = if forwards { 0 } else { text.len() };
        loop {
            if let (true, Some(first)) = (ways.is_empty(), program.first) {
                // No way is under way: on to where one can start.
                while let Some(c) = ahead(position).filter(|c| position != end && !first.holds(*c))
                {
                    position = after(position, c);
                }
            }
            mark += 1;
            let mut visited = 0;
            ways.push(0);
            while let Some(mut step) = ways.pop() {
                while marks[step] != mark {
                    marks[step] = mark;
                    visited += 1;
                    let goes_on = match program.steps[step] {
                        Step::Read(atom) => {
                            reads.push((step, atom));
                            false
                        }
                        Step::Match => {
                            reached.add(position);
                            false
                        }
                        Step::Jump(to) => {
                            step = to;
                            continue;
                        }
                        Step::Split(one, other) => {
                            ways.push(other);
                            step = one;
                            continue;
                        }
                        Step::Save(_)
                        | Step::Forget(..)
                        | Step::RepetitionStarts(_)
                        | Step::RepetitionHasRead(_) => true,
                        Step::Assert(kind, multiline) => {
                            assertion_holds(kind, multiline, text, position)
                        }
                        Step::Look { index, holds } => {
                            self.holds(index, text, position, held) == holds
                        }
                    };
                    if !goes_on {
                        break;
                    }
                    step += 1;
                }
            }
            visits.spend(visited)?;
            let Some(c) = ahead(position).filter(|_| position != end) else {
                return Ok(reached);
            };
            for (step, atom) in reads.drain(..) {
                if self.atoms[atom].reads(c) {
                    ways.push(step + 1);
                }
            }
            position = after(position, c);
        }
    }
}

impl LinearRegex {
    /// The pattern `root`, which has so many `groups`, as steps; none when it cannot be run this
    /// way.
    pub(crate) fn compile(root: &Node, groups: usize, flags: Flags, unicode: bool) -> Option<Self> {
        let mut compiler = Compiler::new(unicode, MAX_STEPS);
        let main = compiler.program(root, flags, Reading::Match { groups })?;
        let reversed = compiler.program(root, flags, Reading::Backwards)?;
        let mut required = Vec::new();
        required_looks(root, flags, unicode, &mut required);
        required.truncate(MAX_REQUIRED);
        let parts = main.steps.len();
        let regex_of = |hir: &Hir| Automaton::compile(hir, parts, WhichCaptures::Implicit);
        Some(Self {
            reader: compiler.reader(main, groups),
            reversed,
            outline: regex_of(&outline(root, flags, unicode)),
            required: required.iter().filter_map(regex_of).collect(),
        })
    }

    /// Where the first `most` matches are, in bytes, as JavaScript's `replace` finds them with the
    /// `g` flag.
    pub(crate) fn match_ranges(
        &self,
        text: &str,
        most: usize,
    ) -> Result<Vec<(usize, usize)>, PatternError> {
        let mut ranges = Vec::new();
        self.each_match(text, 0..0, |start, end, _| {
            ranges.push((start, end));
            ranges.len() < most
        })?;
        Ok(ranges)
    }

    /// The first match, as `JsRegExp::first_match` tells it.
    pub(crate) fn first_match(&self, text: &str) -> Result<Option<MatchGroups>, PatternError> {
        let groups = self.reader.groups;
        let mut first = None;
        let read = self.each_match(text, 0..groups, |start, end, slots| {
            let mut found = vec![None; groups + 1];
            found[0] = Some((start, end));
            read_groups(slots, &mut found[1..]);
            first = Some(found);
            false
        });
        match read {
            Ok(()) => Ok(first),
            Err(Stopped::TooManySlots) if groups > 0 => {
                let mut start = None;
                self.each_match(text, 0..0, |found, _, _| {
                    start = Some(found);
                    false
                })?;
                let mut visits = Visits::of_text(text);
                start.map_or(Ok(None), |start| {
                    self.reader.match_at(text, start, &mut visits)
                })
            }
            Err(stopped) => Err(stopped.into()),
        }
    }

    /// Calls `found` with each match from left to right, where it starts and ends and its slots,
    /// until it says to stop. The slots begin with what the `groups` asked for captured.
    fn each_match(
        &self,
        text: &str,
        groups: Range<usize>,
        mut found: impl FnMut(usize, usize, &[usize]) -> bool,
    ) -> Result<(), Stopped> {
        // What a match needs is looked for first, unless that could take long.
        let mut visits = Visits::of_text(text);
        let mut from = 0;
        if let Some(outline) = &self.outline {
            if visits.in_one_go(outline.steps(), text.len()) {
                let Some(first) = outline.reading().find(&Input::new(text)) else {
                    return Ok(());
                };
                from = first.start();
            }
        }
        for look in &self.required {
            if visits.in_one_go(look.steps(), text.len()) && !look.reading().is_match(text) {
                return Ok(());
            }
        }
        let reader = &self.reader;
        let held = reader.held(text, &mut visits)?;
        let starts = reader.read(&self.reversed, text, (false, from), &held, &mut visits)?;
        let mut machine = Machine::new(reader, groups);
        while let Some(start) = starts.next(from) {
            match machine.run(text, start, &held, &mut visits)? {
                Some((end, slots)) => {
                    if !found(start, end, &slots) {
                        break;
                    }
                    from = if end > start { end } else { end + 1 };
                }
                None => from = start + 1,
            }
        }
        Ok(())
    }
}

/// A set of positions in a text.
#[derive(Default)]
struct Positions(Vec<u64>);

impl Positions {
    fn of(text: &str) -> Self {
        Self(vec![0; text.len() / 64 + 1])
    }

    fn add(&mut self, position: usize) {
        self.0[position / 64] |= 1 << (position % 64);
    }

    fn has(&self, position: usize) -> bool {
        (self.0[position / 64] >> (position % 64)) & 1 == 1
    }

    /// The first of them at or after `from`.
    fn next(&self, from: usize) -> Option<usize> {
        let mut word = from / 64;
        let mut bits = self.0.get(word)? & (u64::MAX << (from % 64));
        while bits == 0 {
            word += 1;
            bits = *self.0.get(word)?;
        }
        Some(word * 64 + bits.trailing_zeros() as usize)
    }
}

/// Why the reading of a text was stopped.
enum Stopped {
    /// The ways through the pattern have more than [`MAX_SLOTS`].
    TooManySlots,
    By(PatternError),
}

impl From<PatternError> for Stopped {
    fn from(error: PatternError) -> Self {
        Self::By(error)
    }
}

impl From<Stopped> for PatternError {
    fn from(stopped: Stopped) -> Self {
        match stopped {
            Stopped::TooManySlots => Self::TooMuchWork,
            Stopped::By(error) => error,
        }
    }
}

/// Reads where `groups` are from the slots of a way, which begin with two for each of them.
fn read_groups(slots: &[usize], groups: &mut [Option<(usize, usize)>]) {
    for (group, slots) in groups.iter_mut().zip(slots.as_chunks::<2>().0) {
        *group = match *slots {
            [start, end] if start != NOT_SET && end != NOT_SET => Some((start, end)),
            _ => None,
        };
    }
}

/// What a way through the pattern remembers: where the groups asked for are, and where the
/// repetitions around it started. Ways share it until one of them changes it.
struct Slots {
    places: Vec<usize>,
    /// How many places all slots have together.
    all: Rc<Cell<usize>>,
}

impl Clone for Slots {
    fn clone(&self) -> Self {
        self.all.set(self.all.get() + self.places.len());
        Self {
            places: self.places.clone(),
            all: Rc::clone(&self.all),
        }
    }
}

impl Drop for Slots {
    fn drop(&mut self) {
        self.all.set(self.all.get() - self.places.len());
    }
}

/// A way through the pattern: the step it is at, and its slots.
type Way = (usize, Rc<Slots>);

/// The machine that finds the match a backtracking engine takes from one position: it keeps
/// every way through the pattern in the order such an engine tries them.
struct Machine<'a> {
    reader: &'a LinearReader,
    /// The program's slots of the groups asked for. A way has those, and then the ones of the
    /// repetitions, which the program has from `repetitions` on.
    groups: Range<usize>,
    repetitions: usize,
    /// How many different ways there can be at one step.
    width: usize,
    marks: Vec<usize>,
    mark: usize,
    stack: Vec<Way>,
    current: Vec<Way>,
    next: Vec<Way>,
}

impl<'a> Machine<'a> {
    fn new(reader: &'a LinearReader, groups: Range<usize>) -> Self {
        let width = reader.main.width();
        Self {
            reader,
            groups: 2 * (groups.start + 1)..2 * (groups.end + 1),
            repetitions: 2 * (reader.groups + 1),
            width,
            marks: vec![0; reader.main.steps.len() * width],
            mark: 0,
            stack: Vec::new(),
            current: Vec::new(),
            next: Vec::new(),
        }
    }

    /// Where a way has the program's slot of a repetition.
    fn repetition(&self, slot: usize) -> usize {
        slot - self.repetitions + self.groups.len()
    }

    /// Where the match that starts at `start` ends, and its slots.
    fn run(
        &mut self,
        text: &str,
        start: usize,
        held: &[Positions],
        visits: &mut Visits,
    ) -> Result<Option<(usize, Vec<usize>)>, Stopped> {
        let mut found = None;
        let mut position = start;
        let LinearReader { main, atoms, .. } = self.reader;
        let slots = self.groups.len() + main.slots - self.repetitions;
        let first = Slots {
            places: vec![NOT_SET; slots],
            all: Rc::new(Cell::new(slots)),
        };
        self.stack.clear();
        self.next.clear();
        self.mark += 1;
        let visited = self.add((0, Rc::new(first)), text, position, held)?;
        visits.spend(slots / SLOTS_PER_VISIT + visited)?;
        while !self.next.is_empty() {
            let mut current = std::mem::take(&mut self.current);
            std::mem::swap(&mut current, &mut self.next);
            self.mark += 1;
            let ahead = char_after(text, position);
            let mut visited = current.len();
            for (step, slots) in current.drain(..) {
                match (main.steps[step], ahead) {
                    (Step::Match, _) => {
                        // The best match so far: a backtracking engine never gets to the ways
                        // after this one.
                        found = Some((position, slots));
                        break;
                    }
                    (Step::Read(atom), Some(c)) if atoms[atom].reads(c) => {
                        let after = position + c.len_utf8();
                        visited += self.add((step + 1, slots), text, after, held)?;
                    }
                    _ => {}
                }
            }
            self.current = current;
            visits.spend(visited)?;
            let Some(c) = ahead else { break };
            position += c.len_utf8();
        }
        Ok(found.map(|(end, slots)| (end, slots.places.clone())))
    }

    /// Follows `way` through the steps that read nothing and keeps the ways it leads to, each at
    /// a step that reads or at the pattern's end. Returns how many steps it visited.
    fn add(
        &mut self,
        way: Way,
        text: &str,
        position: usize,
        held: &[Positions],
    ) -> Result<usize, Stopped> {
        let reader = self.reader;
        let mut visited = 0;
        self.stack.push(way);
        while let Some((mut step, mut slots)) = self.stack.pop() {
            loop {
                let way = step * self.width + self.unread(step, &slots, position);
                if self.marks[way] == self.mark {
                    break;
                }
                self.marks[way] = self.mark;
                visited += 1;
                let goes_on = match reader.main.steps[step] {
                    Step::Read(_) | Step::Match => {
                        self.next.push((step, slots));
                        break;
                    }
                    Step::Jump(to) => {
                        step = to;
                        continue;
                    }
                    Step::Split(one, other) => {
                        self.stack.push((other, Rc::clone(&slots)));
                        step = one;
                        continue;
                    }
                    Step::Save(slot) => {
                        if self.groups.contains(&slot) {
                            let place = slot - self.groups.start;
                            Self::own(&mut slots, &mut visited)?[place] = position;
                        }
                        true
                    }
                    Step::Forget(first, last) => {
                        let first = first.max(self.groups.start);
                        let end = self.groups.end.min(last + 1);
                        if first < end {
                            let places = first - self.groups.start..end - self.groups.start;
                            Self::own(&mut slots, &mut visited)?[places].fill(NOT_SET);
                        }
                        true
                    }
                    Step::RepetitionStarts(slot) => {
                        let place = self.repetition(slot);
                        Self::own(&mut slots, &mut visited)?[place] = position;
                        true
                    }
                    Step::RepetitionHasRead(slot) => {
                        slots.places[self.repetition(slot)] != position
                    }
                    Step::Assert(kind, multiline) => {
                        assertion_holds(kind, multiline, text, position)
                    }
                    Step::Look { index, holds } => {
                        reader.holds(index, text, position, held) == holds
                    }
                };
                if !goes_on {
                    break;
                }
                step += 1;
            }
        }
        Ok(visited)
    }

    /// The slots of a way, to write in: a copy of its own where another way has them too, which
    /// takes the time of so many visits.
    fn own<'s>(slots: &'s mut Rc<Slots>, visited: &mut usize) -> Result<&'s mut [usize], Stopped> {
        if Rc::strong_count(slots) > 1 {
            let count = slots.places.len();
            if slots.all.get() + count > MAX_SLOTS {
                return Err(Stopped::TooManySlots);
            }
            *visited += count / SLOTS_PER_VISIT;
        }
        Ok(&mut Rc::make_mut(slots).places)
    }

    /// How many of the repetitions around `step` have read nothing yet, from the innermost on.
    fn unread(&self, step: usize, slots: &Slots, position: usize) -> usize {
        if self.width == 1 {
            return 0;
        }
        let program = &self.reader.main;
        program.scopes[program.scope_of[step]]
            .iter()
            .rev()
            .take_while(|slot| slots.places[self.repetition(**slot)] == position)
            .count()
    }
}

/// What a program is read for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    /// Which match a backtracking engine finds, and what so many groups captured.
    Match { groups: usize },
    /// Only whether it matches, from left to right.
    Forwards,
    /// Only whether it matches, from right to left.
    Backwards,
}

struct Compiler {
    unicode: bool,
    max_steps: usize,
    looks: Vec<Look>,
    atoms: Vec<Atom>,
    /// The number of each part compiled before, an atom's or a look-around's: a count repeats it.
    known: HashMap<*const Node, usize>,
}

impl Compiler {
    fn new(unicode: bool, max_steps: usize) -> Self {
        Self {
            unicode,
            max_steps,
            looks: Vec::new(),
            atoms: Vec::new(),
            known: HashMap::new(),
        }
    }

    fn reader(self, main: Program, groups: usize) -> LinearReader {
        LinearReader {
            main,
            groups,
            looks: self.looks,
            atoms: self.atoms,
        }
    }

    fn program(&mut self, root: &Node, flags: Flags, reading: Reading) -> Option<Program> {
        let mut out = Writer {
            reading,
            max_steps: self.max_steps,
            visited: 0,
            around: Vec::new(),
            scope: 0,
            program: Program {
                steps: Vec::new(),
                slots: match reading {
                    Reading::Match { groups } => 2 * (groups + 1),
                    Reading::Forwards | Reading::Backwards => 0,
                },
                scope_of: Vec::new(),
                scopes: vec![Vec::new()],
                first: None,
            },
        };
        self.write(&mut out, root, flags)?;
        out.push(Step::Match)?;
        let mut program = out.program;
        program.first = program.first_characters(&self.atoms);
        Some(program)
    }

    fn write(&mut self, out: &mut Writer, node: &Node, flags: Flags) -> Option<()> {
        out.visited += 1;
        if out.visited > VISITED_PARTS_PER_STEP * self.max_steps {
            return None;
        }
        match node {
            Node::Empty => {}
            Node::Literal(_) | Node::Dot | Node::CharClass(_) => {
                let atom = self.atom(node, flags);
                out.push(Step::Read(atom))?;
            }
            Node::Anchor(kind) => {
                out.push(Step::Assert(*kind, flags.multiline))?;
            }
            Node::Seq(nodes) if out.reading == Reading::Backwards => {
                for node in nodes.iter().rev() {
                    self.write(out, node, flags)?;
                }
            }
            Node::Seq(nodes) => {
                for node in nodes {
                    self.write(out, node, flags)?;
                }
            }
            Node::Alt(branches) => {
                let mut jumps = Vec::new();
                for (index, branch) in branches.iter().enumerate() {
                    if index + 1 == branches.len() {
                        self.write(out, branch, flags)?;
                        break;
                    }
                    let split = out.push(Step::Split(0, 0))?;
                    self.write(out, branch, flags)?;
                    jumps.push(out.push(Step::Jump(0))?);
                    out.program.steps[split] = Step::Split(split + 1, out.next());
                }
                for jump in jumps {
                    out.program.steps[jump] = Step::Jump(out.next());
                }
            }
            Node::Group {
                index: Some(index),
                body,
            } if out.finds_the_match() => {
                out.push(Step::Save(2 * index))?;
                self.write(out, body, flags)?;
                out.push(Step::Save(2 * index + 1))?;
            }
            Node::Group { body, .. } => self.write(out, body, flags)?,
            Node::Modified { flags, body } => self.write(out, body, *flags)?,
            Node::Lookaround {
                positive,
                behind,
                body,
            } => {
                let index = self.look(*behind, body, flags)?;
                out.push(Step::Look {
                    index,
                    holds: *positive,
                })?;
            }
            Node::Repeat { .. } => self.write_repeat(out, node, flags)?,
            Node::Backref(_) => return None,
        }
        Some(())
    }

    fn write_repeat(&mut self, out: &mut Writer, repeat: &Node, flags: Flags) -> Option<()> {
        let Node::Repeat {
            body,
            min,
            max,
            greedy,
            capture_start,
            capture_end,
        } = repeat
        else {
            return None;
        };
        // A `{0}` repetition never executes its body: skip emitting it so nested bounded
        // repetitions around `{0}` cannot exceed LinearReader's step cap while regex-syntax
        // folds them to empty.
        if *max == Some(0) {
            return Some(());
        }
        let forgets = (out.finds_the_match() && capture_start <= capture_end)
            .then_some(Step::Forget(2 * capture_start, 2 * capture_end + 1));
        for _ in 0..*min {
            let before = out.next();
            if let Some(forgets) = forgets {
                out.push(forgets)?;
            }
            self.write(out, body, flags)?;
            if out.next() == before {
                // A body with no steps, such as `(?:)`.
                break;
            }
        }
        // JavaScript fails a repetition past the minimum that has read nothing. Which match it
        // finds depends on that; whether the pattern matches at all does not.
        let slot = (out.finds_the_match() && can_match_nothing(body)).then(|| {
            out.program.slots += 1;
            out.program.slots - 1
        });
        let mut splits = Vec::new();
        for _ in 0..max.map_or(1, |max| max.saturating_sub(*min)) {
            splits.push(out.push(Step::Split(0, 0))?);
            if let Some(forgets) = forgets {
                out.push(forgets)?;
            }
            if let Some(slot) = slot {
                out.push(Step::RepetitionStarts(slot))?;
                out.enter(slot)?;
            }
            self.write(out, body, flags)?;
            if let Some(slot) = slot {
                out.push(Step::RepetitionHasRead(slot))?;
                out.leave();
            }
        }
        if let (None, Some(split)) = (max, splits.first()) {
            out.push(Step::Jump(*split))?;
        }
        let end = out.next();
        for split in splits {
            out.program.steps[split] = if *greedy {
                Step::Split(split + 1, end)
            } else {
                Step::Split(end, split + 1)
            };
        }
        Some(())
    }

    /// The number of the atom `node` is.
    fn atom(&mut self, node: &Node, flags: Flags) -> usize {
        let part = std::ptr::from_ref(node);
        if let Some(known) = self.known.get(&part) {
            return *known;
        }
        let atom = Atom::of(node, flags, self.unicode);
        let index = match self.atoms.iter().position(|known| *known == atom) {
            Some(index) => index,
            None => {
                self.atoms.push(atom);
                self.atoms.len() - 1
            }
        };
        self.known.insert(part, index);
        index
    }

    /// The number of the look-around with this body; one written twice is asked once.
    fn look(&mut self, behind: bool, body: &Node, flags: Flags) -> Option<usize> {
        let part = std::ptr::from_ref(body);
        let (mut atoms, mut assertions) = (Vec::new(), Vec::new());
        let look = if self.reads_one(body, flags, &mut atoms, &mut assertions) {
            Look::Beside {
                behind,
                atoms,
                assertions,
            }
        } else if let Some(known) = self.known.get(&part) {
            return Some(*known);
        } else {
            let reading = if behind {
                Reading::Forwards
            } else {
                Reading::Backwards
            };
            let program = self.program(body, flags, reading)?;
            Look::Read { behind, program }
        };
        let index = match self.looks.iter().position(|known| *known == look) {
            Some(index) => index,
            None if self.looks.len() < MAX_LOOKAROUNDS => {
                self.looks.push(look);
                self.looks.len() - 1
            }
            None => return None,
        };
        if matches!(self.looks[index], Look::Read { .. }) {
            self.known.insert(part, index);
        }
        Some(index)
    }

    /// Whether a look-around's body is one character or one assertion, or a choice of such: then
    /// they are in `atoms` and `assertions`.
    fn reads_one(
        &mut self,
        body: &Node,
        flags: Flags,
        atoms: &mut Vec<usize>,
        assertions: &mut Vec<(AnchorKind, bool)>,
    ) -> bool {
        match body {
            Node::Literal(_) | Node::Dot | Node::CharClass(_) => {
                atoms.push(self.atom(body, flags));
                true
            }
            Node::Anchor(kind) => {
                assertions.push((*kind, flags.multiline));
                true
            }
            Node::Group { body, .. } => self.reads_one(body, flags, atoms, assertions),
            Node::Modified { flags, body } => self.reads_one(body, *flags, atoms, assertions),
            Node::Alt(branches) => branches
                .iter()
                .all(|branch| self.reads_one(branch, flags, atoms, assertions)),
            _ => false,
        }
    }
}

/// A program as it is written.
struct Writer {
    reading: Reading,
    max_steps: usize,
    visited: usize,
    /// The repetitions around the next step that must read something, and which of the program's
    /// scopes they are.
    around: Vec<usize>,
    scope: usize,
    program: Program,
}

impl Writer {
    fn finds_the_match(&self) -> bool {
        matches!(self.reading, Reading::Match { .. })
    }

    fn next(&self) -> usize {
        self.program.steps.len()
    }

    fn push(&mut self, step: Step) -> Option<usize> {
        if self.next() >= self.max_steps {
            return None;
        }
        self.program.steps.push(step);
        self.program.scope_of.push(self.scope);
        Some(self.next() - 1)
    }

    fn enter(&mut self, slot: usize) -> Option<()> {
        self.around.push(slot);
        self.find_scope();
        (self.around.len() <= MAX_EMPTY_REPEAT_NESTING).then_some(())
    }

    fn leave(&mut self) {
        self.around.pop();
        self.find_scope();
    }

    fn find_scope(&mut self) {
        let scopes = &mut self.program.scopes;
        self.scope = match scopes.iter().rposition(|scope| *scope == self.around) {
            Some(known) => known,
            None => {
                scopes.push(self.around.clone());
                scopes.len() - 1
            }
        };
    }
}

impl Program {
    /// How many different ways there can be at one step.
    fn width(&self) -> usize {
        1 + self.scopes.iter().map(Vec::len).max().unwrap_or(0)
    }

    /// The characters a match can start with, every assertion and look-around taken to hold;
    /// none when it can be empty.
    fn first_characters(&self, atoms: &[Atom]) -> Option<First> {
        let mut first = First::default();
        let mut seen = vec![false; self.steps.len()];
        let mut left = vec![0];
        while let Some(step) = left.pop() {
            if std::mem::replace(&mut seen[step], true) {
                continue;
            }
            match self.steps[step] {
                Step::Match => return None,
                Step::Read(atom) => first.add(&atoms[atom]),
                Step::Jump(to) => left.push(to),
                Step::Split(one, other) => left.extend([one, other]),
                _ => left.push(step + 1),
            }
        }
        Some(first)
    }
}

pub(crate) fn char_after(text: &str, position: usize) -> Option<char> {
    let byte = *text.as_bytes().get(position)?;
    if byte.is_ascii() {
        Some(char::from(byte))
    } else {
        text.get(position..)?.chars().next()
    }
}

pub(crate) fn char_before(text: &str, position: usize) -> Option<char> {
    let byte = *text.as_bytes().get(position.checked_sub(1)?)?;
    if byte.is_ascii() {
        Some(char::from(byte))
    } else {
        text.get(..position)?.chars().next_back()
    }
}

pub(crate) fn assertion_holds(
    kind: AnchorKind,
    multiline: bool,
    text: &str,
    position: usize,
) -> bool {
    let ends_a_line = |beside: Option<char>| multiline && beside.is_some_and(is_line_terminator);
    let is_boundary = || {
        char_before(text, position).is_some_and(is_ascii_word)
            != char_after(text, position).is_some_and(is_ascii_word)
    };
    match kind {
        AnchorKind::Start => position == 0 || ends_a_line(char_before(text, position)),
        AnchorKind::End => position == text.len() || ends_a_line(char_after(text, position)),
        AnchorKind::WordBoundary => is_boundary(),
        AnchorKind::NonWordBoundary => !is_boundary(),
    }
}

pub(crate) fn can_match_nothing(node: &Node) -> bool {
    match node {
        Node::Literal(_) | Node::Dot | Node::CharClass(_) => false,
        Node::Seq(nodes) => nodes.iter().all(can_match_nothing),
        Node::Alt(branches) => branches.iter().any(can_match_nothing),
        Node::Group { body, .. } | Node::Modified { body, .. } => can_match_nothing(body),
        Node::Repeat { body, min, .. } => *min == 0 || can_match_nothing(body),
        Node::Empty | Node::Anchor(_) | Node::Lookaround { .. } | Node::Backref(_) => true,
    }
}

/// Whether a part of the pattern that can match nothing is repeated.
pub(crate) fn repeats_nothing(node: &Node) -> bool {
    match node {
        Node::Repeat { body, .. } => can_match_nothing(body) || repeats_nothing(body),
        Node::Seq(nodes) | Node::Alt(nodes) => nodes.iter().any(repeats_nothing),
        Node::Group { body, .. } | Node::Modified { body, .. } | Node::Lookaround { body, .. } => {
            repeats_nothing(body)
        }
        Node::Empty
        | Node::Literal(_)
        | Node::Dot
        | Node::CharClass(_)
        | Node::Anchor(_)
        | Node::Backref(_) => false,
    }
}

/// Whether a repetition can leave out a group that the one before it captured: JavaScript forgets
/// what the group captured then, and `regex-automata` keeps it.
pub(crate) fn repeats_a_group(node: &Node) -> bool {
    match node {
        Node::Repeat { body, max, .. } => {
            (*max != Some(1) && can_leave_out_a_group(body)) || repeats_a_group(body)
        }
        Node::Seq(nodes) | Node::Alt(nodes) => nodes.iter().any(repeats_a_group),
        Node::Group { body, .. } | Node::Modified { body, .. } | Node::Lookaround { body, .. } => {
            repeats_a_group(body)
        }
        Node::Empty
        | Node::Literal(_)
        | Node::Dot
        | Node::CharClass(_)
        | Node::Anchor(_)
        | Node::Backref(_) => false,
    }
}

/// Whether a way through this part goes past one of its groups.
pub(crate) fn can_leave_out_a_group(node: &Node) -> bool {
    match node {
        Node::Alt(branches) => branches.iter().any(has_a_group),
        Node::Repeat { body, min: 0, .. } | Node::Lookaround { body, .. } => has_a_group(body),
        Node::Seq(nodes) => nodes.iter().any(can_leave_out_a_group),
        Node::Group { body, .. } | Node::Modified { body, .. } | Node::Repeat { body, .. } => {
            can_leave_out_a_group(body)
        }
        Node::Empty
        | Node::Literal(_)
        | Node::Dot
        | Node::CharClass(_)
        | Node::Anchor(_)
        | Node::Backref(_) => false,
    }
}

fn has_a_group(node: &Node) -> bool {
    match node {
        Node::Group { index, body } => index.is_some() || has_a_group(body),
        Node::Seq(nodes) | Node::Alt(nodes) => nodes.iter().any(has_a_group),
        Node::Repeat { body, .. } | Node::Modified { body, .. } | Node::Lookaround { body, .. } => {
            has_a_group(body)
        }
        Node::Empty
        | Node::Literal(_)
        | Node::Dot
        | Node::CharClass(_)
        | Node::Anchor(_)
        | Node::Backref(_) => false,
    }
}

/// The pattern without its look-arounds: it matches wherever the pattern does, and elsewhere too.
fn outline(node: &Node, flags: Flags, unicode: bool) -> Hir {
    let part = |node: &Node| outline(node, flags, unicode);
    match node {
        Node::Literal(_) | Node::Dot | Node::CharClass(_) => {
            Atom::of(node, flags, unicode).outline()
        }
        Node::Anchor(AnchorKind::Start) if !flags.multiline => Hir::look(HirLook::Start),
        Node::Anchor(AnchorKind::End) if !flags.multiline => Hir::look(HirLook::End),
        Node::Anchor(AnchorKind::WordBoundary) => Hir::look(HirLook::WordAscii),
        Node::Seq(nodes) => Hir::concat(nodes.iter().map(part).collect()),
        Node::Alt(branches) => Hir::alternation(branches.iter().map(part).collect()),
        Node::Group { body, .. } => part(body),
        Node::Modified { flags, body } => outline(body, *flags, unicode),
        Node::Repeat { body, min, max, .. } => {
            let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
            Hir::repetition(Repetition {
                min: count(*min),
                max: max.map(count),
                greedy: true,
                sub: Box::new(part(body)),
            })
        }
        Node::Empty | Node::Anchor(_) | Node::Lookaround { .. } | Node::Backref(_) => Hir::empty(),
    }
}

/// The bodies of the look-arounds every match passes, each as its outline.
fn required_looks(node: &Node, flags: Flags, unicode: bool, required: &mut Vec<Hir>) {
    match node {
        Node::Seq(nodes) => {
            for node in nodes {
                required_looks(node, flags, unicode, required);
            }
        }
        Node::Group { body, .. } => required_looks(body, flags, unicode, required),
        Node::Modified { flags, body } => required_looks(body, *flags, unicode, required),
        Node::Repeat { body, min, .. } if *min > 0 => {
            required_looks(body, flags, unicode, required);
        }
        Node::Lookaround {
            positive: true,
            body,
            ..
        } if !can_match_nothing(body) => required.push(outline(body, flags, unicode)),
        _ => {}
    }
}
