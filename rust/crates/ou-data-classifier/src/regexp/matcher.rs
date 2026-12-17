//! Runs a compiled pattern over a text of UTF-16 code units.
//!
//! The match it finds is JavaScript's: the first place a match starts, and there the first one
//! the pattern's order of choices comes to. It tries one way and backs out of it to the next,
//! with its own stack, so no text makes it run out of one.
//!
//! Every quantifier the detectors are written with is bounded, which holds what one place can
//! cost. Past [`Matcher::FREE_STEPS`] steps a character of the text it also remembers the states
//! that came to nothing - a step of the pattern at a place of the text - and never tries one
//! twice, so a text made to take long is read in time in line with its length all the same.
//!
//! A state is remembered when it is first tried: tried again, the first try must have come to
//! nothing, or the match would have ended it. That holds across the places a match is tried from,
//! since where a state leads does not depend on where the match started, but not across matches:
//! the states of the try that matched did not all come to nothing, so they are forgotten when it
//! does. Nor is a state remembered inside a repetition that has read nothing yet, whose end asks
//! whether it read anything ([`super::program::Memo::progress`]).

use super::program::{Program, Step, StepAt};
use super::syntax::Assertion;
use crate::js::is_js_white_space;

/// No position noted.
const NOWHERE: usize = usize::MAX;

/// A way not taken yet, or what to put back on the way out.
#[derive(Debug, Clone, Copy)]
enum Pending {
    /// Go on at a step.
    Step { at: StepAt, position: usize },
    /// Give one character back, down to `fewest`, and go on after the repeat.
    Less {
        repeat: StepAt,
        position: usize,
        fewest: usize,
    },
    /// Take one character more, up to `left` of them, and go on after the repeat.
    More {
        repeat: StepAt,
        position: usize,
        left: usize,
    },
    /// Put back a noted position.
    Note { note: usize, position: usize },
}

/// A pattern at work on one text.
pub(super) struct Matcher<'a> {
    program: &'a Program,
    text: &'a [u16],
    pending: Vec<Pending>,
    notes: Vec<usize>,
    /// How many steps were taken: each step of the pattern, each way backed out of, and each
    /// character a repeat read or gave back.
    steps: usize,
    /// The states that came to nothing, a bit each, once they are remembered.
    failed: Option<Vec<u64>>,
    /// The bits the try from the current start set: forgotten when it matches.
    tried: Vec<usize>,
    /// Remember them from the first: what the tests hold the shortcut to.
    remembers_at_once: bool,
}

impl<'a> Matcher<'a> {
    /// How many steps may be taken, a character of the text, before states are remembered: the
    /// steps, not the ways backed out of, since a pattern can read on a long way after each.
    const FREE_STEPS: usize = 32;

    pub(super) fn new(program: &'a Program, text: &'a [u16]) -> Self {
        Self {
            program,
            text,
            pending: Vec::new(),
            notes: if program.groups > 1 || program.notes > 2 {
                vec![NOWHERE; program.notes]
            } else {
                Vec::new()
            },
            steps: 0,
            failed: None,
            tried: Vec::new(),
            remembers_at_once: false,
        }
    }

    /// Counts a step.
    #[inline]
    fn worked(&mut self) {
        self.steps += 1;
    }

    /// How many steps were taken: what the tests hold to a bound in line with the text's length.
    #[cfg(test)]
    pub(super) fn work(&self) -> usize {
        self.steps
    }

    #[cfg(test)]
    pub(super) fn remembering_at_once(mut self) -> Self {
        self.remembers_at_once = true;
        self
    }

    /// The first match that starts at `from` or after it: its start and its end.
    pub(super) fn find(&mut self, from: usize) -> Option<(usize, usize)> {
        if self.remembers_at_once && self.failed.is_none() {
            self.remember();
        }
        let mut start = from;
        loop {
            start = self.next_start(start)?;
            self.pending.clear();
            self.notes.fill(NOWHERE);
            self.tried.clear();
            let end = if self.program.unicode {
                self.run::<true>(0, start, true)
            } else {
                self.run::<false>(0, start, true)
            };
            if let Some(end) = end {
                self.forget_tried();
                return Some((start, end));
            }
            start = next_place(self.text, start, self.program.unicode);
        }
    }

    /// Forgets the states the try that matched set: some of them led to the match.
    fn forget_tried(&mut self) {
        if let Some(failed) = &mut self.failed {
            for bit in self.tried.drain(..) {
                if let Some(word) = failed.get_mut(bit / 64) {
                    *word &= !(1u64 << (bit % 64));
                }
            }
        }
        self.tried.clear();
    }

    /// Where a group's capture starts and ends, after a match.
    pub(super) fn group(&self, group: usize) -> Option<(usize, usize)> {
        let start = *self.notes.get(group * 2)?;
        let end = *self.notes.get(group * 2 + 1)?;
        (start != NOWHERE && end != NOWHERE).then_some((start, end))
    }

    /// The next place a match may start at: one whose character a match can start with, after
    /// none it cannot come after, and never inside a character of two code units where the
    /// pattern reads whole ones.
    fn next_start(&self, from: usize) -> Option<usize> {
        let text = self.text;
        let unicode = self.program.unicode;
        let Some(starts) = &self.program.starts else {
            return (from <= text.len()).then_some(from);
        };
        let not_after = self.program.not_after.as_ref();
        let mut at = from;
        while let Some(&unit) = text.get(at) {
            let before = at.checked_sub(1).and_then(|before| text.get(before));
            let can_start = if unicode && unit >= 0x80 {
                let is_inside = is_low(unit) && before.is_some_and(|before| is_high(*before));
                !is_inside && starts.has(read_forwards::<true>(text, at).map_or(0, |read| read.0))
            } else {
                starts.has(u32::from(unit))
            };
            if can_start {
                // With whole characters, a half before this place is left to the pattern.
                let refused = match (not_after, before) {
                    (Some(set), Some(&before)) if !unicode || before < 0x80 => {
                        set.has(u32::from(before))
                    }
                    _ => false,
                };
                if !refused {
                    return Some(at);
                }
            }
            at += 1;
        }
        None
    }

    fn remember(&mut self) {
        if let Some(memo) = &self.program.memo {
            let bits = memo.count * (self.text.len() + 1);
            self.failed = Some(vec![0; bits / 64 + 1]);
        }
    }

    /// Whether a state came to nothing before; from now on it did.
    fn came_to_nothing(&mut self, at: StepAt, position: usize) -> bool {
        let (Some(failed), Some(memo)) = (&mut self.failed, &self.program.memo) else {
            return false;
        };
        let Some(slot) = memo.slots.get(at).copied().flatten() else {
            return false;
        };
        let has_read_nothing = memo.progress.get(at).is_some_and(|notes| {
            notes
                .iter()
                .any(|note| self.notes.get(*note) == Some(&position))
        });
        if has_read_nothing {
            return false;
        }
        let bit = slot * (self.text.len() + 1) + position;
        let Some(word) = failed.get_mut(bit / 64) else {
            return false;
        };
        let mask = 1u64 << (bit % 64);
        let known = *word & mask != 0;
        if !known {
            *word |= mask;
            self.tried.push(bit);
        }
        known
    }

    /// Runs the steps from `at` at a position, to where they match. `is_pattern`: the pattern's
    /// own steps rather than a look-around's, whose states are not remembered - a look-around
    /// that matched is asked again.
    fn run<const UNICODE: bool>(
        &mut self,
        at: StepAt,
        position: usize,
        is_pattern: bool,
    ) -> Option<usize> {
        let floor = self.pending.len();
        let program = self.program;
        let text = self.text;
        let (mut at, mut position) = (at, position);
        loop {
            self.worked();
            let goes_on = if is_pattern && self.came_to_nothing(at, position) {
                None
            } else {
                match program.steps.get(at) {
                    Some(Step::Read { set, behind }) => read::<UNICODE>(text, position, *behind)
                        .filter(|(character, _)| program.sets[*set].has(*character))
                        .map(|(_, next)| (at + 1, next)),
                    Some(Step::Repeat { .. }) => self
                        .repeat::<UNICODE>(at, position)
                        .map(|next| (at + 1, next)),
                    Some(Step::Choose {
                        first,
                        second,
                        first_starts,
                        second_starts,
                    }) => {
                        let next = read::<UNICODE>(text, position, false).map(|read| read.0);
                        let can = |starts: &Option<usize>| {
                            starts.is_none_or(|set| {
                                next.is_some_and(|character| program.sets[set].has(character))
                            })
                        };
                        match (can(first_starts), can(second_starts)) {
                            (true, true) => {
                                self.pending.push(Pending::Step {
                                    at: *second,
                                    position,
                                });
                                Some((*first, position))
                            }
                            (true, false) => Some((*first, position)),
                            (false, true) => Some((*second, position)),
                            (false, false) => None,
                        }
                    }
                    Some(Step::Jump(next)) => Some((*next, position)),
                    Some(Step::Note(note)) => {
                        self.note(*note, position);
                        Some((at + 1, position))
                    }
                    Some(Step::Forget { first, last }) => {
                        for note in *first..=*last {
                            self.note(note, NOWHERE);
                        }
                        Some((at + 1, position))
                    }
                    Some(Step::Advanced(note)) => {
                        (self.notes.get(*note) != Some(&position)).then_some((at + 1, position))
                    }
                    Some(Step::Assert(assertion)) => {
                        holds(*assertion, text, position).then_some((at + 1, position))
                    }
                    Some(Step::Look { negate, next }) => {
                        let found = self.run::<UNICODE>(at + 1, position, false).is_some();
                        (found != *negate).then_some((*next, position))
                    }
                    Some(Step::BackReference { group, behind }) => self
                        .same_as_group(*group, position, *behind)
                        .map(|next| (at + 1, next)),
                    Some(Step::Match) | None => {
                        self.pending.truncate(floor);
                        return Some(position);
                    }
                }
            };
            (at, position) = match goes_on {
                Some(next) => next,
                None => self.back_out::<UNICODE>(floor)?,
            };
        }
    }

    /// The next way not taken since `floor`, or none when none is left.
    fn back_out<const UNICODE: bool>(&mut self, floor: usize) -> Option<(StepAt, usize)> {
        if self.failed.is_none() && self.steps > Self::FREE_STEPS * (self.text.len() + 256) {
            self.remember();
        }
        let text = self.text;
        // The pattern is the matcher's for as long as it is: read it apart from the matcher.
        let program = self.program;
        while self.pending.len() > floor {
            self.worked();
            match self.pending.pop()? {
                Pending::Step { at, position } => return Some((at, position)),
                Pending::Note { note, position } => {
                    if let Some(noted) = self.notes.get_mut(note) {
                        *noted = position;
                    }
                }
                Pending::Less {
                    repeat,
                    position,
                    fewest,
                } => {
                    let Some(Step::Repeat { behind, follow, .. }) = program.steps.get(repeat)
                    else {
                        continue;
                    };
                    let mut position = position;
                    while position != fewest {
                        self.worked();
                        position = read::<UNICODE>(text, position, !*behind)
                            .map_or(fewest, |(_, before)| before);
                        if self.can_follow::<UNICODE>(*follow, position) {
                            if position != fewest {
                                self.pending.push(Pending::Less {
                                    repeat,
                                    position,
                                    fewest,
                                });
                            }
                            return Some((repeat + 1, position));
                        }
                    }
                }
                Pending::More {
                    repeat,
                    position,
                    left,
                } => {
                    let Some(Step::Repeat {
                        set,
                        behind,
                        follow,
                        ..
                    }) = program.steps.get(repeat)
                    else {
                        continue;
                    };
                    let (mut position, mut left) = (position, left);
                    while left > 0 {
                        self.worked();
                        let Some((_, next)) = read::<UNICODE>(text, position, *behind)
                            .filter(|(character, _)| program.sets[*set].has(*character))
                        else {
                            break;
                        };
                        position = next;
                        left -= 1;
                        if self.can_follow::<UNICODE>(*follow, position) {
                            self.pending.push(Pending::More {
                                repeat,
                                position,
                                left,
                            });
                            return Some((repeat + 1, position));
                        }
                    }
                }
            }
        }
        None
    }

    /// Whether what follows a repeat can start at a position.
    fn can_follow<const UNICODE: bool>(&self, follow: Option<usize>, position: usize) -> bool {
        follow.is_none_or(|set| {
            read::<UNICODE>(self.text, position, false)
                .is_some_and(|(character, _)| self.program.sets[set].has(character))
        })
    }

    /// Reads a repeat of one character: as many as it can, or as few, the rest left pending.
    fn repeat<const UNICODE: bool>(&mut self, at: StepAt, start: usize) -> Option<usize> {
        let program = self.program;
        let Some(Step::Repeat {
            set,
            min,
            max,
            greedy,
            behind,
            ..
        }) = program.steps.get(at)
        else {
            return None;
        };
        let set = &program.sets[*set];
        let most = if *greedy { *max } else { *min };
        let mut position = start;
        let mut fewest = start;
        let mut count = 0;
        while count < most {
            self.worked();
            match read::<UNICODE>(self.text, position, *behind) {
                Some((character, next)) if set.has(character) => position = next,
                _ => break,
            }
            count += 1;
            if count == *min {
                fewest = position;
            }
        }
        if count < *min {
            return None;
        }
        if !*greedy {
            if max > min {
                self.pending.push(Pending::More {
                    repeat: at,
                    position,
                    left: max - min,
                });
            }
        } else if position != fewest {
            self.pending.push(Pending::Less {
                repeat: at,
                position,
                fewest,
            });
        }
        Some(position)
    }

    fn note(&mut self, note: usize, position: usize) {
        if let Some(noted) = self.notes.get_mut(note) {
            self.pending.push(Pending::Note {
                note,
                position: *noted,
            });
            *noted = position;
        }
    }

    /// Where the text a group captured ends when it is written again at a position. A group
    /// that captured nothing is written as nothing.
    fn same_as_group(&self, group: usize, position: usize, behind: bool) -> Option<usize> {
        let Some((start, end)) = self.group(group) else {
            return Some(position);
        };
        let captured = self.text.get(start..end)?;
        let (from, to) = if behind {
            (position.checked_sub(captured.len())?, position)
        } else {
            (position, position + captured.len())
        };
        (self.text.get(from..to)? == captured).then_some(if behind { from } else { to })
    }
}

/// The next place a match is tried from (`AdvanceStringIndex`): one code unit on, or past both
/// halves of a character where the pattern reads whole ones.
pub(super) fn next_place(text: &[u16], at: usize, unicode: bool) -> usize {
    let is_pair = unicode
        && text.get(at).copied().is_some_and(is_high)
        && text.get(at + 1).copied().is_some_and(is_low);
    if is_pair {
        at + 2
    } else {
        at + 1
    }
}

fn is_high(unit: u16) -> bool {
    (0xd800..0xdc00).contains(&unit)
}

fn is_low(unit: u16) -> bool {
    (0xdc00..0xe000).contains(&unit)
}

fn pair(high: u16, low: u16) -> u32 {
    0x10000 + ((u32::from(high) - 0xd800) << 10) + (u32::from(low) - 0xdc00)
}

/// The character after a position, and where it ends; before it and where it starts, `behind`.
#[inline]
fn read<const UNICODE: bool>(text: &[u16], position: usize, behind: bool) -> Option<(u32, usize)> {
    if behind {
        read_backwards::<UNICODE>(text, position)
    } else {
        read_forwards::<UNICODE>(text, position)
    }
}

#[inline]
fn read_forwards<const UNICODE: bool>(text: &[u16], position: usize) -> Option<(u32, usize)> {
    let unit = *text.get(position)?;
    if UNICODE && is_high(unit) {
        if let Some(&low) = text.get(position + 1).filter(|low| is_low(**low)) {
            return Some((pair(unit, low), position + 2));
        }
    }
    Some((u32::from(unit), position + 1))
}

#[inline]
fn read_backwards<const UNICODE: bool>(text: &[u16], position: usize) -> Option<(u32, usize)> {
    let at = position.checked_sub(1)?;
    let unit = *text.get(at)?;
    if UNICODE && is_low(unit) {
        if let Some(before) = at.checked_sub(1) {
            if let Some(&high) = text.get(before).filter(|high| is_high(**high)) {
                return Some((pair(high, unit), before));
            }
        }
    }
    Some((u32::from(unit), at))
}

fn is_word(unit: Option<&u16>) -> bool {
    unit.is_some_and(|unit| matches!(unit, 0x30..=0x39 | 0x41..=0x5a | 0x5f | 0x61..=0x7a))
}

fn ends_a_line(unit: Option<&u16>) -> bool {
    unit.is_some_and(|unit| {
        is_js_white_space(*unit) && matches!(unit, 0x0a | 0x0d | 0x2028 | 0x2029)
    })
}

/// Whether a place of a text is the one a pattern asks for.
fn holds(assertion: Assertion, text: &[u16], position: usize) -> bool {
    let before = position.checked_sub(1).and_then(|at| text.get(at));
    let after = text.get(position);
    match assertion {
        Assertion::Start { multiline } => position == 0 || (multiline && ends_a_line(before)),
        Assertion::End { multiline } => position == text.len() || (multiline && ends_a_line(after)),
        Assertion::WordBoundary => is_word(before) != is_word(after),
        Assertion::NotWordBoundary => is_word(before) == is_word(after),
    }
}
