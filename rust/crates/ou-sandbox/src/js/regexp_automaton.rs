//! An expression that `regex-automata` runs, and the memory it keeps from one match to the next.
//!
//! While it reads a text it works out the states of a lazy DFA: some kilobytes for an expression
//! people write, four megabytes at most. An expression keeps them for the next text, but only
//! while the expressions of the whole server keep little enough together: a script can compile
//! as many as it likes.

use crate::js::regexp::MatchGroups;
use parking_lot::Mutex;
use regex_automata::meta::{BuildError, Builder, Cache, Config, Regex};
use regex_automata::nfa::thompson::{State, WhichCaptures};
use regex_automata::{Input, Match, PatternID};
use std::mem::size_of;
use std::sync::atomic::{AtomicUsize, Ordering};

/// How much memory a compiled expression may take, and what it works out in each direction.
const SIZE_LIMIT: usize = 2 * 1024 * 1024;

/// How much memory all expressions may keep together from one match to the next.
const KEPT_LIMIT: usize = 64 * 1024 * 1024;

/// How much they keep now.
static KEPT: AtomicUsize = AtomicUsize::new(0);

/// A part of what all expressions may keep, given back when this is dropped.
#[derive(Debug)]
struct Room(usize);

impl Room {
    fn take(bytes: usize) -> Option<Self> {
        let kept = KEPT.fetch_add(bytes, Ordering::Relaxed);
        let room = Self(bytes);
        (kept.saturating_add(bytes) <= KEPT_LIMIT).then_some(room)
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        KEPT.fetch_sub(self.0, Ordering::Relaxed);
    }
}

/// An expression compiled for `regex-automata`.
#[derive(Debug)]
pub(super) struct Automaton {
    regex: Regex,
    /// What it keeps for the next matches: as many as there were at the same time.
    kept: Mutex<Vec<(Cache, Room)>>,
}

impl Automaton {
    /// Compiles what `build` hands to the builder, with these of its groups.
    pub(super) fn compile(
        groups: WhichCaptures,
        build: impl FnOnce(&Builder) -> Result<Regex, Box<BuildError>>,
    ) -> Result<Self, Box<BuildError>> {
        let config = Config::new()
            .which_captures(groups)
            .nfa_size_limit(Some(SIZE_LIMIT))
            .dfa_size_limit(Some(SIZE_LIMIT))
            .hybrid_cache_capacity(SIZE_LIMIT);
        let regex = build(Builder::new().configure(config))?;
        Ok(Self {
            regex,
            kept: Mutex::default(),
        })
    }

    /// The first match in the part of a text that `input` says.
    pub(super) fn find(&self, input: &Input<'_>) -> Option<Match> {
        self.search(|cache| self.regex.search_with(cache, input))
    }

    pub(super) fn is_match(&self, text: &str) -> bool {
        let input = Input::new(text).earliest(true);
        self.search(|cache| self.regex.search_half_with(cache, &input))
            .is_some()
    }

    /// Where that match and its groups are.
    pub(super) fn groups(&self, input: &Input<'_>) -> Option<MatchGroups> {
        let mut captures = self.regex.create_captures();
        self.search(|cache| self.regex.search_captures_with(cache, input, &mut captures));
        captures.is_match().then(|| {
            captures
                .iter()
                .map(|group| group.map(|span| (span.start, span.end)))
                .collect()
        })
    }

    fn search<T>(&self, search: impl FnOnce(&mut Cache) -> T) -> T {
        let kept = self.kept.lock().pop();
        let mut cache = kept.map_or_else(|| self.regex.create_cache(), |(cache, _)| cache);
        let found = search(&mut cache);
        if let Some(room) = Room::take(cache.memory_usage()) {
            self.kept.lock().push((cache, room));
        }
        found
    }

    /// The groups that have a name, each with its place in a match.
    pub(super) fn named_groups(&self) -> Vec<(String, usize)> {
        let names = self.regex.group_info().pattern_names(PatternID::ZERO);
        names
            .enumerate()
            .filter_map(|(place, name)| Some((name?.to_string(), place)))
            .collect()
    }

    /// How much memory the compiled expression takes.
    pub(super) fn size(&self) -> usize {
        self.regex.memory_usage()
    }

    /// How many steps it has at most.
    pub(super) fn steps(&self) -> usize {
        self.size() / size_of::<State>()
    }

    /// How much memory its groups take at most while a text is matched: for each step where every
    /// group matched, twice.
    pub(super) fn size_of_groups(&self) -> usize {
        let places = self.regex.group_info().explicit_slot_len();
        self.steps().saturating_mul(2 * places * size_of::<usize>())
    }

    /// How much memory it keeps for the next matches.
    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        self.kept.lock().iter().map(|(_, room)| room.0).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<BuildError>>;

    const TEXT: &str = "request 1f0c2d3e-0000-4000-8000-00000000abcd, 12 ms";

    fn ids() -> Result<Automaton, Box<BuildError>> {
        let id = "([0-9a-f]{8})-(?:([0-9a-f]{4})-){3}[0-9a-f]{12}";
        Automaton::compile(WhichCaptures::All, |builder| {
            builder.build(id).map_err(Box::new)
        })
    }

    fn groups(ids: &Automaton) -> Option<MatchGroups> {
        ids.groups(&Input::new(TEXT))
    }

    #[test]
    fn expressions_keep_so_much_memory_together_for_their_next_match() -> TestResult {
        let found = Some(vec![Some((8, 44)), Some((8, 16)), Some((27, 31))]);
        let early = ids()?;
        assert_eq!(groups(&early), found);
        let kept = early.kept();
        assert!((1..64 * 1024).contains(&kept), "{kept}");
        // The next match uses what the first one kept.
        assert_eq!(groups(&early), found);
        assert_eq!(early.kept.lock().len(), 1);

        // While the others keep all there is, one finds the same and keeps nothing.
        let others = Room::take(KEPT_LIMIT - KEPT.load(Ordering::Relaxed));
        assert!(others.is_some());
        let late = ids()?;
        assert_eq!(groups(&late), found);
        assert_eq!(groups(&late), found);
        assert_eq!(late.kept(), 0);
        drop(others);
        assert!(late.is_match(TEXT));
        assert!(late.kept() > 0);
        Ok(())
    }

    #[test]
    fn what_an_expression_kept_is_given_back_with_it() -> TestResult {
        let before = KEPT.load(Ordering::Relaxed);
        let ids = ids()?;
        assert!(ids.find(&Input::new(TEXT)).is_some());
        assert!(ids.kept() > 0);
        assert_eq!(KEPT.load(Ordering::Relaxed), before + ids.kept());
        drop(ids);
        assert_eq!(KEPT.load(Ordering::Relaxed), before);
        Ok(())
    }
}
