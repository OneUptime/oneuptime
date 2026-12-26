//! An expression that `regex-automata` runs, and the memory it keeps from one match to the next.
//!
//! While it reads a text it works out the states of a lazy DFA: some kilobytes for an expression
//! people write, four megabytes at most. An expression keeps them for the next text, but only
//! while the expressions of the whole server keep little enough together: a script can compile
//! as many as it likes.

use crate::js::regexp::MatchGroups;
use crate::js::regexp_backtrack::{AnchorKind, Flags, Node, LINE_TERMINATORS};
use crate::js::regexp_case::CaseMatching;
use parking_lot::Mutex;
use regex_automata::meta::{Builder, Cache, Config, Regex};
use regex_automata::nfa::thompson::{State, WhichCaptures};
use regex_automata::{Input, Match};
use regex_syntax::hir::{Capture, Class, ClassUnicode, ClassUnicodeRange, Hir, Look, Repetition};
use std::mem::size_of;
use std::sync::atomic::{AtomicUsize, Ordering};

/// How much memory a compiled expression may take, and what it works out in each direction.
pub(super) const SIZE_LIMIT: usize = 2 * 1024 * 1024;

/// How many parts an expression may have, the ranges of its classes among them. Those of a larger
/// one are not looked at: each takes about a step, and together more than [`SIZE_LIMIT`].
const MOST_PARTS: usize = SIZE_LIMIT / size_of::<State>();

/// In an expression of how many parts at most `regex-automata` looks for literals that a match
/// has, to look for these first. It tries each part for itself, which takes seconds for thousands.
const MOST_PARTS_WITH_LITERALS: usize = 1_000;

/// How often an expression may say that a part is repeated: each time takes the part's steps
/// again.
const MOST_REPEATED: usize = 1_000;

/// How deep its parts may sit in one another: `regex-automata` calls itself for each.
const DEEPEST: usize = 128;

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

/// What an expression keeps from one match for the next: as many of them as there were matches at
/// the same time.
#[derive(Debug)]
pub(super) struct Kept<T>(Mutex<Vec<(T, Room)>>);

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T> Kept<T> {
    pub(super) fn take(&self) -> Option<T> {
        self.0.lock().pop().map(|(kept, _)| kept)
    }

    /// Keeps what takes so many bytes, when all expressions together have room for it.
    pub(super) fn put(&self, kept: T, bytes: usize) {
        if let Some(room) = Room::take(bytes) {
            self.0.lock().push((kept, room));
        }
    }
}

/// An expression compiled for `regex-automata`.
#[derive(Debug)]
pub(super) struct Automaton {
    regex: Regex,
    /// How long the longest word is, in bytes, when the expression is nothing but a list of words.
    longest_word: Option<usize>,
    kept: Kept<Cache>,
}

impl Automaton {
    /// Compiles an expression that has so many parts, with these of its groups; none when it takes
    /// more memory than it may.
    pub(super) fn compile(expression: &Hir, parts: usize, groups: WhichCaptures) -> Option<Self> {
        let properties = expression.properties();
        let is_list_of_words = properties.is_alternation_literal();
        let config = Config::new()
            .which_captures(groups)
            .auto_prefilter(parts <= MOST_PARTS_WITH_LITERALS || is_list_of_words)
            .nfa_size_limit(Some(SIZE_LIMIT))
            .dfa_size_limit(Some(SIZE_LIMIT))
            .hybrid_cache_capacity(SIZE_LIMIT);
        let mut builder = Builder::new();
        let regex = builder.configure(config).build_from_hir(expression).ok()?;
        Some(Self {
            regex,
            longest_word: properties.maximum_len().filter(|_| is_list_of_words),
            kept: Kept::default(),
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
        let kept = self.kept.take();
        let mut cache = kept.unwrap_or_else(|| self.regex.create_cache());
        let found = search(&mut cache);
        let bytes = cache.memory_usage();
        self.kept.put(cache, bytes);
        found
    }

    pub(super) fn longest_word(&self) -> Option<usize> {
        self.longest_word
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
        self.kept.0.lock().iter().map(|(_, room)| room.0).sum()
    }
}

/// The pattern `root` as `regex-syntax` has it, and how many parts that has; none for a pattern
/// with a part that no automaton reads as JavaScript does, and for one with too many.
pub(super) fn expression_of(root: &Node, flags: Flags, unicode: bool) -> Option<(Hir, usize)> {
    let mut parts = Parts {
        unicode,
        left: MOST_PARTS,
    };
    let expression = parts.of(root, flags, DEEPEST)?;
    Some((expression, MOST_PARTS - parts.left))
}

/// Writes a pattern's parts as `regex-syntax` has them, until there are too many.
struct Parts {
    /// Whether the pattern has the `u` or the `v` flag.
    unicode: bool,
    left: usize,
}

impl Parts {
    /// The part `node`, which others may sit in so many levels deep; none for one with a
    /// look-around, a reference back to a group, flags of its own, very many repetitions, or `^` or
    /// `$` at every line: JavaScript has four characters that end one. The sandbox's own engines run
    /// those.
    fn of(&mut self, node: &Node, flags: Flags, levels: usize) -> Option<Hir> {
        self.take(1)?;
        let levels = levels.checked_sub(1)?;
        Some(match node {
            Node::Empty => Hir::empty(),
            Node::Seq(nodes) => Hir::concat(self.sequence(nodes, flags, levels)?),
            Node::Alt(branches) => Hir::alternation(self.each(branches, flags, levels)?),
            Node::Literal(c) => {
                let case = CaseMatching::of(flags.ignore_case, self.unicode);
                let mut cases: Vec<char> = case.others_of_range(*c, *c).collect();
                if cases.is_empty() {
                    Hir::literal(c.encode_utf8(&mut [0; 4]).as_bytes())
                } else {
                    cases.push(*c);
                    self.class(ClassUnicode::new(
                        cases.into_iter().map(|c| ClassUnicodeRange::new(c, c)),
                    ))?
                }
            }
            Node::Dot => {
                let ends = LINE_TERMINATORS.iter().filter(|_| !flags.dot_all);
                let mut class = ClassUnicode::new(ends.map(|c| ClassUnicodeRange::new(*c, *c)));
                class.negate();
                self.class(class)?
            }
            Node::CharClass(class) => self.class(class.to_set())?,
            Node::Anchor(AnchorKind::Start) if !flags.multiline => Hir::look(Look::Start),
            Node::Anchor(AnchorKind::End) if !flags.multiline => Hir::look(Look::End),
            Node::Anchor(AnchorKind::WordBoundary) => Hir::look(Look::WordAscii),
            Node::Anchor(AnchorKind::NonWordBoundary) => Hir::look(Look::WordAsciiNegate),
            Node::Group { index: None, body } => self.of(body, flags, levels)?,
            Node::Group {
                index: Some(index),
                body,
            } => Hir::capture(Capture {
                index: u32::try_from(*index).ok()?,
                name: None,
                sub: Box::new(self.of(body, flags, levels)?),
            }),
            Node::Repeat { min, max, .. } if *min.max(&max.unwrap_or(0)) > MOST_REPEATED => {
                return None;
            }
            Node::Repeat {
                body,
                min,
                max,
                greedy,
                ..
            } => Hir::repetition(Repetition {
                min: u32::try_from(*min).ok()?,
                max: max.map(u32::try_from).transpose().ok()?,
                greedy: *greedy,
                sub: Box::new(self.of(body, flags, levels)?),
            }),
            Node::Anchor(_)
            | Node::Lookaround { .. }
            | Node::Backref(_)
            | Node::Modified { .. } => return None,
        })
    }

    /// The parts that follow one another, each text of characters without another case as one.
    fn sequence(&mut self, nodes: &[Node], flags: Flags, levels: usize) -> Option<Vec<Hir>> {
        let case = CaseMatching::of(flags.ignore_case, self.unicode);
        let plain = |node: &Node| match node {
            Node::Literal(c) => Some(*c).filter(|c| case.others_of_range(*c, *c).next().is_none()),
            _ => None,
        };
        let parts = nodes.chunk_by(|one, next| plain(one).is_some() && plain(next).is_some());
        parts
            .map(|part| match part {
                [node] => self.of(node, flags, levels),
                text => {
                    self.take(1)?;
                    let text: String = text.iter().filter_map(plain).collect();
                    Some(Hir::literal(text.into_bytes()))
                }
            })
            .collect()
    }

    fn each(&mut self, nodes: &[Node], flags: Flags, levels: usize) -> Option<Vec<Hir>> {
        nodes
            .iter()
            .map(|node| self.of(node, flags, levels))
            .collect()
    }

    fn class(&mut self, class: ClassUnicode) -> Option<Hir> {
        self.take(class.ranges().len())?;
        Some(Hir::class(Class::Unicode(class)))
    }

    fn take(&mut self, parts: usize) -> Option<()> {
        self.left = self.left.checked_sub(parts)?;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), &'static str>;

    const TEXT: &str = "request 1f0c2d3e-0000-4000-8000-00000000abcd, 12 ms";

    fn ids() -> Result<Automaton, &'static str> {
        let id = "([0-9a-f]{8})-(?:([0-9a-f]{4})-){3}[0-9a-f]{12}";
        let id = regex_syntax::parse(id).map_err(|_| "not read")?;
        Automaton::compile(&id, 9, WhichCaptures::All).ok_or("not compiled")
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
        assert_eq!(early.kept.0.lock().len(), 1);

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
