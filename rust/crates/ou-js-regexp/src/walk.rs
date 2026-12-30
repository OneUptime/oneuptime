//! Finds a match in a long text, or with an expression of very many steps, and counts what that
//! takes.
//!
//! `regex-automata` goes through a text in one go, and nothing stops it on the way: that can take
//! minutes where the same place in the text has very many ways through the expression. This goes
//! through the text byte by byte, over the same lazy automaton: all the ways that are open at a
//! place are one state of it, worked out the first time they are met.

use crate::automaton::{Held, Kept, WorkedOut, SIZE_LIMIT};
use crate::visits::Visits;
use crate::PatternError;
use regex_automata::hybrid::dfa::{Builder, Cache, DFA};
use regex_automata::hybrid::LazyStateID;
use regex_automata::nfa::thompson::{Compiler, Config, WhichCaptures};
use regex_automata::{Anchored, Input, MatchKind};
use regex_syntax::hir::Hir;
use std::collections::HashSet;
use std::mem::size_of;
use std::ops::Range;

/// How many bytes are read before they are counted.
const BLOCK: usize = 4 * 1024;

/// What working out a state takes, in visits: so many, and so many more for each byte it is kept
/// in, about one for each way through the expression.
const VISITS_PER_STATE: usize = 32;
const VISITS_PER_BYTE_OF_A_STATE: usize = 2;

/// How many steps are remembered at most.
const MOST_TAKEN: usize = 64 * 1024;

/// An expression that is walked through a text.
#[derive(Debug)]
pub(crate) struct Walker {
    /// Says where the first match ends.
    forwards: DFA,
    /// Says where the match with that end starts.
    backwards: DFA,
    /// What it keeps for the next texts: as many as were read at the same time.
    kept: Kept<Walk>,
}

/// What both automata have worked out so far.
#[derive(Debug)]
struct Walk {
    forwards: States,
    backwards: States,
}

impl WorkedOut for Walk {
    fn size(&self) -> usize {
        self.forwards.size() + self.backwards.size()
    }
}

/// An expression that is walked through one text.
pub(crate) struct Walking<'a> {
    walker: &'a Walker,
    worked_out: Held<'a, Walk>,
}

/// The states of an automaton that were worked out.
#[derive(Debug)]
struct States {
    cache: Cache,
    /// How much memory they took when that was last looked at.
    memory: usize,
    /// How many bytes the largest of them is kept in.
    largest: usize,
    /// The steps taken from states where a match may end and at the text's end: the automaton does
    /// not say of those whether it had to work them out.
    taken: HashSet<Step>,
    /// How often the automaton had forgotten its states then, to begin anew.
    cleared: usize,
}

/// A state, and the byte that is read there: none at the text's end.
type Step = (LazyStateID, Option<u8>);

impl Walker {
    /// For the expression `expression`; none when it takes more memory than it may.
    pub(crate) fn compile(expression: &Hir) -> Option<Self> {
        let automaton = |backwards, kind| {
            let config = Config::new()
                .reverse(backwards)
                .which_captures(WhichCaptures::None)
                .nfa_size_limit(Some(SIZE_LIMIT));
            let mut compiler = Compiler::new();
            let steps = compiler.configure(config).build_from_hir(expression).ok()?;
            let config = DFA::config()
                .match_kind(kind)
                .cache_capacity(SIZE_LIMIT)
                .skip_cache_capacity_check(true);
            Builder::new().configure(config).build_from_nfa(steps).ok()
        };
        Some(Self {
            forwards: automaton(false, MatchKind::LeftmostFirst)?,
            backwards: automaton(true, MatchKind::All)?,
            kept: Kept::default(),
        })
    }

    /// Walks through one text.
    pub(crate) fn walking(&self) -> Walking<'_> {
        Walking {
            walker: self,
            worked_out: self.kept.hold(),
        }
    }

    /// Where the first match from `from` on is, or only one that starts there when `anchored`.
    fn find(
        &self,
        walk: &mut Walk,
        text: &str,
        mut from: usize,
        anchored: bool,
        visits: &mut Visits,
    ) -> Result<Option<(usize, usize)>, PatternError> {
        loop {
            let Some(end) = self.end(walk, text, from, anchored, visits)? else {
                return Ok(None);
            };
            let start = if anchored || end == from {
                from
            } else {
                self.start(walk, text, from..end, visits)?
            };
            if text.is_char_boundary(start) {
                return Ok(Some((start, end)));
            }
            // Nothing is matched there, between two bytes of one character.
            from = text.ceil_char_boundary(start);
        }
    }

    /// Where the first match from `from` on ends.
    fn end(
        &self,
        walk: &mut Walk,
        text: &str,
        from: usize,
        anchored: bool,
        visits: &mut Visits,
    ) -> Result<Option<usize>, PatternError> {
        let how = if anchored {
            Anchored::Yes
        } else {
            Anchored::No
        };
        let input = Input::new(text).range(from..).anchored(how);
        let states = &mut walk.forwards;
        let first = self.forwards.start_state_forward(&mut states.cache, &input);
        let blocks = text.as_bytes()[from..].chunks(BLOCK).map(<[u8]>::iter);
        let first = first.map_err(|_| PatternError::TooMuchWork)?;
        let matched = states.walk(&self.forwards, first, blocks, None, visits)?;
        Ok(matched.map(|length| from + length))
    }

    /// Where the match starts that ends where `within` does, and in it.
    fn start(
        &self,
        walk: &mut Walk,
        text: &str,
        within: Range<usize>,
        visits: &mut Visits,
    ) -> Result<usize, PatternError> {
        let input = Input::new(text).range(within.clone());
        let input = input.anchored(Anchored::Yes);
        let states = &mut walk.backwards;
        let first = self
            .backwards
            .start_state_reverse(&mut states.cache, &input);
        let bytes = text.as_bytes();
        let blocks = bytes[within.clone()].rchunks(BLOCK);
        let blocks = blocks.map(|block| block.iter().rev());
        let before = within.start.checked_sub(1).map(|before| bytes[before]);
        let first = first.map_err(|_| PatternError::TooMuchWork)?;
        let matched = states.walk(&self.backwards, first, blocks, before, visits)?;
        // There is always one: the other automaton found the match.
        matched
            .map(|length| within.end - length)
            .ok_or(PatternError::TooMuchWork)
    }
}

impl Walking<'_> {
    /// Where the first match from `from` on is, or only one that starts there when `anchored`. What
    /// was worked out for one that is given up is not kept.
    pub(crate) fn find(
        &mut self,
        text: &str,
        from: usize,
        anchored: bool,
        visits: &mut Visits,
    ) -> Result<Option<(usize, usize)>, PatternError> {
        let walker = self.walker;
        let walk = self.worked_out.so_far(|| Walk {
            forwards: States::of(&walker.forwards),
            backwards: States::of(&walker.backwards),
        });
        let found = walker.find(walk, text, from, anchored, visits);
        if found.is_err() {
            self.worked_out.forget();
        }
        found
    }
}

impl States {
    fn of(automaton: &DFA) -> Self {
        let cache = automaton.create_cache();
        Self {
            memory: cache.memory_usage(),
            cache,
            largest: 0,
            taken: HashSet::new(),
            cleared: 0,
        }
    }

    /// How much memory they take.
    fn size(&self) -> usize {
        self.cache.memory_usage() + self.taken.capacity() * size_of::<Step>()
    }

    /// Goes from the state `first` through the bytes of `blocks`, and by the one `beyond` them or
    /// the text's end. Says how many bytes had been read where there was a match last.
    fn walk<'t, B: Iterator<Item = &'t u8>>(
        &mut self,
        automaton: &DFA,
        first: LazyStateID,
        blocks: impl Iterator<Item = B>,
        beyond: Option<u8>,
        visits: &mut Visits,
    ) -> Result<Option<usize>, PatternError> {
        let mut state = first;
        let (mut read, mut matched) = (0, None);
        for block in blocks {
            let before = read;
            for byte in block {
                state = self.next(automaton, state, Some(*byte), visits)?;
                if state.is_match() {
                    // An automaton knows of a match one byte later.
                    matched = Some(read);
                } else if state.is_dead() {
                    break;
                }
                read += 1;
            }
            visits.spend_on_reading(read - before)?;
            if state.is_dead() {
                return Ok(matched);
            }
        }
        let last = self.next(automaton, state, beyond, visits)?;
        Ok(if last.is_match() { Some(read) } else { matched })
    }

    /// The state after `state` with the next byte, or at the text's end.
    #[inline(always)]
    fn next(
        &mut self,
        automaton: &DFA,
        state: LazyStateID,
        byte: Option<u8>,
        visits: &mut Visits,
    ) -> Result<LazyStateID, PatternError> {
        let is_told = byte.is_some() && !state.is_tagged();
        if let (true, Some(byte)) = (is_told, byte) {
            let next = automaton.next_state_untagged(&self.cache, state, byte);
            if !next.is_unknown() {
                return Ok(next);
            }
        }
        let next = match byte {
            Some(byte) => automaton.next_state(&mut self.cache, state, byte),
            None => automaton.next_eoi_state(&mut self.cache, state),
        };
        let next = next.map_err(|_| PatternError::TooMuchWork)?;
        if is_told || (next != state && self.is_new((state, byte))) {
            visits.spend(self.work_of_a_state(automaton))?;
        }
        Ok(next)
    }

    /// Whether a step was not taken before.
    fn is_new(&mut self, step: Step) -> bool {
        if self.cleared != self.cache.clear_count() || self.taken.len() == MOST_TAKEN {
            self.cleared = self.cache.clear_count();
            self.taken.clear();
        }
        self.taken.insert(step)
    }

    /// About what it took to work out the last state, in visits.
    fn work_of_a_state(&mut self, automaton: &DFA) -> usize {
        let memory = self.cache.memory_usage();
        let next_ones = size_of::<LazyStateID>() << automaton.byte_classes().stride2();
        let grown = memory.saturating_sub(self.memory + next_ones);
        self.memory = memory;
        self.largest = self.largest.max(grown);
        VISITS_PER_STATE + VISITS_PER_BYTE_OF_A_STATE * self.largest
    }
}
