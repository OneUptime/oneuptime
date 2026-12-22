//! A parsed pattern as the steps [`super::matcher`] runs.
//!
//! A bounded repeat of one character is one step, however often it repeats; an unbounded one is
//! its fewest as one step and then a loop that reads one character a turn, so that the matcher's
//! memo sees every place it reads. A repeat of a group is written out, its copies after the
//! fewest each optional, since no detector repeats a group more than a few times. A look-behind
//! is read from its end to its start, as JavaScript reads one.
//!
//! What can come next is worked out where it saves a try: the characters a match can start
//! with, the ones it cannot come right after, and for a choice or a repeat the characters what
//! follows it can start with. Each only leaves out a try that would fail.

use super::character_set::{CharacterSet, MAX_CODE_POINT, MAX_CODE_UNIT};
use super::parser::{ParsedPattern, PatternError, PatternFlags};
use super::syntax::{Assertion, SyntaxNode};

/// The most steps a pattern is written out to.
const MAX_STEPS: usize = 50_000;

/// Where a step is in a program.
pub(super) type StepAt = usize;

/// A set's place among the program's sets.
pub(super) type SetAt = usize;

/// One step of a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Step {
    /// Reads one character that the set holds.
    Read { set: SetAt, behind: bool },
    /// Reads `min` to `max` characters that the set holds.
    Repeat {
        set: SetAt,
        min: usize,
        max: usize,
        greedy: bool,
        behind: bool,
        /// What the step after it can start with, when that says anything.
        follow: Option<SetAt>,
    },
    /// Goes on at `first`, and at `second` when that comes to nothing.
    Choose {
        first: StepAt,
        second: StepAt,
        first_starts: Option<SetAt>,
        second_starts: Option<SetAt>,
    },
    /// Goes on at another step.
    Jump(StepAt),
    /// Notes the position: where a group starts or ends, or where a repetition began.
    Note(usize),
    /// Forgets what the groups of these notes captured: a repetition starts anew.
    Forget { first: usize, last: usize },
    /// Fails where nothing was read since the note: a repetition of nothing ends its repeat.
    Advanced(usize),
    /// A place the pattern asks for.
    Assert(Assertion),
    /// Looks around the position with the steps after this one, up to their `Match`, and goes
    /// on at `next`.
    Look { negate: bool, next: StepAt },
    /// Reads the same text as a group captured.
    BackReference { group: usize, behind: bool },
    /// The pattern, or a look-around's, matched.
    Match,
}

/// A pattern compiled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Program {
    pub(super) steps: Vec<Step>,
    pub(super) sets: Vec<CharacterSet>,
    /// How many positions its steps note: two a group, the whole match's among them, and one
    /// for each repeat that asks whether anything was read.
    pub(super) notes: usize,
    /// How many groups it has, the whole match counted as the first.
    pub(super) groups: usize,
    pub(super) unicode: bool,
    /// The characters a match starts with, when every match reads one.
    pub(super) starts: Option<CharacterSet>,
    /// The characters a match cannot come right after.
    pub(super) not_after: Option<CharacterSet>,
    /// Each step's place in the memo of states that came to nothing, for the steps a choice or
    /// a repeat goes on at; none when the pattern refers back to a group, whose states depend
    /// on more than where they are.
    pub(super) memo: Option<Memo>,
}

/// The steps whose states are remembered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Memo {
    /// By step: its place among the remembered ones.
    pub(super) slots: Vec<Option<usize>>,
    pub(super) count: usize,
    /// By step: the notes of the repetitions it is inside that end where nothing was read. Where
    /// one of them holds the position, the repetition has read nothing yet, and whether the
    /// state comes to anything depends on that as well as on where it is: such a state is not
    /// remembered.
    pub(super) progress: Vec<Vec<usize>>,
}

/// What a node can start with: the characters it can read first, and whether it can match
/// without reading any.
struct Starts {
    set: CharacterSet,
    can_be_empty: bool,
}

/// Compiles a parsed pattern.
pub(super) fn compile(
    parsed: &ParsedPattern,
    flags: PatternFlags,
) -> Result<Program, PatternError> {
    let groups = parsed.capture_count + 1;
    let mut compiler = Compiler {
        steps: Vec::new(),
        progress_of_steps: Vec::new(),
        progress: Vec::new(),
        sets: Vec::new(),
        notes: groups * 2,
        max_character: if flags.unicode {
            MAX_CODE_POINT
        } else {
            MAX_CODE_UNIT
        },
        has_back_references: false,
        in_lookaround: false,
    };
    compiler.emit(&parsed.root, false, None)?;
    compiler.push(Step::Match)?;
    let starts = compiler.starts_of(&parsed.root);
    let memo = (!compiler.has_back_references)
        .then(|| remembered(&compiler.steps, compiler.progress_of_steps.clone()));
    Ok(Program {
        starts: (!starts.can_be_empty).then_some(starts.set),
        not_after: compiler.not_after(&parsed.root),
        steps: compiler.steps,
        sets: compiler.sets,
        notes: compiler.notes,
        groups,
        unicode: flags.unicode,
        memo,
    })
}

/// The steps a choice or a repeat goes on at.
fn remembered(steps: &[Step], progress: Vec<Vec<usize>>) -> Memo {
    let mut slots = vec![None; steps.len()];
    let mut count = 0;
    let mut remember = |at: StepAt| {
        if let Some(slot @ None) = slots.get_mut(at) {
            *slot = Some(count);
            count += 1;
        }
    };
    for (at, step) in steps.iter().enumerate() {
        match step {
            Step::Repeat { .. } => remember(at + 1),
            Step::Choose { first, second, .. } => {
                remember(*first);
                remember(*second);
            }
            _ => {}
        }
    }
    Memo {
        slots,
        count,
        progress,
    }
}

struct Compiler {
    steps: Vec<Step>,
    /// By step: the progress notes of the repetitions it is inside ([`Memo::progress`]).
    progress_of_steps: Vec<Vec<usize>>,
    /// The progress notes of the repetitions being written, the innermost last.
    progress: Vec<usize>,
    sets: Vec<CharacterSet>,
    notes: usize,
    max_character: u32,
    has_back_references: bool,
    in_lookaround: bool,
}

impl Compiler {
    fn push(&mut self, step: Step) -> Result<StepAt, PatternError> {
        if self.steps.len() >= MAX_STEPS {
            return Err(PatternError::Unsupported("too many steps"));
        }
        self.steps.push(step);
        self.progress_of_steps.push(self.progress.clone());
        Ok(self.steps.len() - 1)
    }

    fn set_at(&mut self, set: CharacterSet) -> SetAt {
        if let Some(at) = self.sets.iter().position(|known| *known == set) {
            return at;
        }
        self.sets.push(set);
        self.sets.len() - 1
    }

    /// The characters a node of one character reads; none for any other node.
    fn characters_of(&self, node: &SyntaxNode) -> Option<CharacterSet> {
        match node {
            SyntaxNode::Character {
                character,
                ignore_case,
            } => {
                let set = CharacterSet::of(*character);
                Some(if *ignore_case {
                    set.ignoring_case()
                } else {
                    set
                })
            }
            SyntaxNode::Set {
                set,
                negate,
                ignore_case,
            } => {
                let members = if *ignore_case {
                    set.ignoring_case()
                } else {
                    set.clone()
                };
                Some(if *negate {
                    members.complement(self.max_character)
                } else {
                    members
                })
            }
            _ => None,
        }
    }

    /// What a node can start with, read forwards.
    fn starts_of(&self, node: &SyntaxNode) -> Starts {
        if let Some(set) = self.characters_of(node) {
            return Starts {
                set,
                can_be_empty: false,
            };
        }
        match node {
            SyntaxNode::Group { body, .. } => self.starts_of(body),
            SyntaxNode::BackReference(_) => Starts {
                set: CharacterSet::from_ranges([(0, self.max_character)]),
                can_be_empty: true,
            },
            SyntaxNode::Repeat { min, max, body, .. } => {
                let body = self.starts_of(body);
                Starts {
                    can_be_empty: *min == 0 || body.can_be_empty,
                    set: if *max == Some(0) {
                        CharacterSet::default()
                    } else {
                        body.set
                    },
                }
            }
            SyntaxNode::Alternation(options) => {
                let mut starts = Starts {
                    set: CharacterSet::default(),
                    can_be_empty: false,
                };
                for option in options {
                    let option = self.starts_of(option);
                    starts.set = starts.set.union(&option.set);
                    starts.can_be_empty |= option.can_be_empty;
                }
                starts
            }
            SyntaxNode::Sequence(items) => {
                let mut starts = Starts {
                    set: CharacterSet::default(),
                    can_be_empty: true,
                };
                for item in items {
                    let item = self.starts_of(item);
                    starts.set = starts.set.union(&item.set);
                    if !item.can_be_empty {
                        starts.can_be_empty = false;
                        break;
                    }
                }
                starts
            }
            // What reads nothing.
            _ => Starts {
                set: CharacterSet::default(),
                can_be_empty: true,
            },
        }
    }

    /// What a node and what follows it can start with: none when that says nothing, since both
    /// can match without reading a character.
    fn starts_with(
        &self,
        node: &SyntaxNode,
        follow: Option<&CharacterSet>,
    ) -> Option<CharacterSet> {
        let starts = self.starts_of(node);
        if !starts.can_be_empty {
            return Some(starts.set);
        }
        follow.map(|follow| starts.set.union(follow))
    }

    /// The characters a match cannot come right after: those of one character that a negative
    /// look-behind at the pattern's start refuses.
    fn not_after(&self, root: &SyntaxNode) -> Option<CharacterSet> {
        let items = match root {
            SyntaxNode::Sequence(items) => items.as_slice(),
            one => std::slice::from_ref(one),
        };
        let mut refused = CharacterSet::default();
        for item in items {
            let SyntaxNode::Lookaround {
                behind,
                negate,
                body,
            } = item
            else {
                break;
            };
            if !(*behind && *negate) {
                continue;
            }
            let options = match body.as_ref() {
                SyntaxNode::Alternation(options) => options.as_slice(),
                one => std::slice::from_ref(one),
            };
            for option in options {
                if let Some(set) = self.characters_of(option) {
                    refused = refused.union(&set);
                }
            }
        }
        (!refused.ranges().is_empty()).then_some(refused)
    }

    /// Writes a node's steps. `follow`: what comes after it can start with, when that is known.
    fn emit(
        &mut self,
        node: &SyntaxNode,
        behind: bool,
        follow: Option<&CharacterSet>,
    ) -> Result<(), PatternError> {
        if let Some(set) = self.characters_of(node) {
            let set = self.set_at(set);
            self.push(Step::Read { set, behind })?;
            return Ok(());
        }
        match node {
            SyntaxNode::Assertion(assertion) => {
                self.push(Step::Assert(*assertion))?;
            }
            SyntaxNode::Lookaround {
                behind,
                negate,
                body,
            } => {
                let look = self.push(Step::Look {
                    negate: *negate,
                    next: 0,
                })?;
                let was_inside = std::mem::replace(&mut self.in_lookaround, true);
                self.emit(body, *behind, None)?;
                self.in_lookaround = was_inside;
                self.push(Step::Match)?;
                self.steps[look] = Step::Look {
                    negate: *negate,
                    next: self.steps.len(),
                };
            }
            SyntaxNode::Group { index, body } => {
                if self.in_lookaround {
                    // What it captured would have to be forgotten as the pattern backs out of
                    // the look-around. No detector has one.
                    return Err(PatternError::Unsupported("a group inside a look-around"));
                }
                self.push(Step::Note(index * 2))?;
                self.emit(body, false, follow)?;
                self.push(Step::Note(index * 2 + 1))?;
            }
            SyntaxNode::BackReference(group) => {
                self.has_back_references = true;
                self.push(Step::BackReference {
                    group: *group,
                    behind,
                })?;
            }
            SyntaxNode::Alternation(options) => self.emit_options(options, behind, follow)?,
            SyntaxNode::Sequence(items) => self.emit_sequence(items, behind, follow)?,
            SyntaxNode::Repeat {
                min,
                max,
                greedy,
                body,
            } => self.emit_repeat(Repetition {
                min: usize::try_from(*min).unwrap_or(usize::MAX),
                max: max.map(|max| usize::try_from(max).unwrap_or(usize::MAX)),
                greedy: *greedy,
                body,
                behind,
                follow,
            })?,
            // Nothing to read, and what one character reads is written above.
            SyntaxNode::Empty | SyntaxNode::Character { .. } | SyntaxNode::Set { .. } => {}
        }
        Ok(())
    }

    fn emit_sequence(
        &mut self,
        items: &[SyntaxNode],
        behind: bool,
        follow: Option<&CharacterSet>,
    ) -> Result<(), PatternError> {
        if behind {
            for item in items.iter().rev() {
                self.emit(item, true, None)?;
            }
            return Ok(());
        }
        // What can follow each item: what the items after it can start with.
        let mut follows: Vec<Option<CharacterSet>> = vec![follow.cloned()];
        for item in items.iter().skip(1).rev() {
            let after = follows.last().and_then(Option::as_ref);
            follows.push(self.starts_with(item, after));
        }
        for (item, follow) in items.iter().zip(follows.iter().rev()) {
            self.emit(item, false, follow.as_ref())?;
        }
        Ok(())
    }

    fn emit_options(
        &mut self,
        options: &[SyntaxNode],
        behind: bool,
        follow: Option<&CharacterSet>,
    ) -> Result<(), PatternError> {
        let mut to_the_end = Vec::new();
        for (index, option) in options.iter().enumerate() {
            let Some(rest) = options.get(index + 1..).filter(|rest| !rest.is_empty()) else {
                self.emit(option, behind, follow)?;
                break;
            };
            let (first_starts, second_starts) = if behind {
                (None, None)
            } else {
                (
                    self.starts_with(option, follow),
                    self.starts_with(&SyntaxNode::Alternation(rest.to_vec()), follow),
                )
            };
            let choice = self.emit_choice(first_starts, second_starts)?;
            self.emit(option, behind, follow)?;
            to_the_end.push(self.push(Step::Jump(0))?);
            let next = self.steps.len();
            self.set_second(choice, next);
        }
        let end = self.steps.len();
        for jump in to_the_end {
            self.steps[jump] = Step::Jump(end);
        }
        Ok(())
    }

    /// A choice whose first way is the step after it, and whose second is set later.
    fn emit_choice(
        &mut self,
        first_starts: Option<CharacterSet>,
        second_starts: Option<CharacterSet>,
    ) -> Result<StepAt, PatternError> {
        let first_starts = first_starts.map(|set| self.set_at(set));
        let second_starts = second_starts.map(|set| self.set_at(set));
        let first = self.steps.len() + 1;
        self.push(Step::Choose {
            first,
            second: first,
            first_starts,
            second_starts,
        })
    }

    fn set_second(&mut self, choice: StepAt, at: StepAt) {
        if let Some(Step::Choose { second, .. }) = self.steps.get_mut(choice) {
            *second = at;
        }
    }

    /// Turns a choice round: the way written second is tried first.
    fn set_lazy(&mut self, choice: StepAt) {
        if let Some(Step::Choose {
            first,
            second,
            first_starts,
            second_starts,
        }) = self.steps.get_mut(choice)
        {
            std::mem::swap(first, second);
            std::mem::swap(first_starts, second_starts);
        }
    }

    fn emit_repeat(&mut self, repetition: Repetition<'_>) -> Result<(), PatternError> {
        let Repetition {
            min,
            max,
            greedy,
            body,
            behind,
            follow,
        } = repetition;
        let mut min = min;
        if let Some(set) = self.characters_of(body) {
            let set = self.set_at(set);
            if let Some(max) = max {
                let follow = follow
                    .filter(|_| !behind)
                    .map(|follow| self.set_at(follow.clone()));
                self.push(Step::Repeat {
                    set,
                    min,
                    max,
                    greedy,
                    behind,
                    follow,
                })?;
                return Ok(());
            }
            // Unbounded: its fewest at once, then a loop below, one character a turn - one step
            // reading all it can would read the same characters again each time it is entered.
            if min > 0 {
                self.push(Step::Repeat {
                    set,
                    min,
                    max: min,
                    greedy,
                    behind,
                    follow: None,
                })?;
                min = 0;
            }
        }
        // After a copy of the body comes another, or what follows the repeat.
        let body_starts = self.starts_of(body);
        let after_a_copy = if behind {
            None
        } else {
            follow.map(|follow| follow.union(&body_starts.set))
        };
        let after_a_copy = after_a_copy.as_ref();
        for _ in 0..min {
            self.forget_groups(body)?;
            self.emit(body, behind, after_a_copy)?;
        }
        let (copy_starts, rest_starts) = if behind {
            (None, None)
        } else {
            (self.starts_with(body, follow), follow.cloned())
        };
        // Whether a copy may read nothing: JavaScript ends the repeat there.
        let progress = body_starts.can_be_empty.then(|| {
            self.notes += 1;
            self.notes - 1
        });
        let Some(max) = max else {
            // body*: the choice, the body, and back to the choice.
            let choice = self.emit_choice(copy_starts, rest_starts)?;
            self.emit_copy(body, behind, after_a_copy, progress)?;
            self.push(Step::Jump(choice))?;
            let end = self.steps.len();
            self.set_second(choice, end);
            if !greedy {
                self.set_lazy(choice);
            }
            return Ok(());
        };
        let mut choices = Vec::new();
        for _ in min..max {
            choices.push(self.emit_choice(copy_starts.clone(), rest_starts.clone())?);
            self.emit_copy(body, behind, after_a_copy, progress)?;
        }
        let end = self.steps.len();
        for choice in choices {
            self.set_second(choice, end);
            if !greedy {
                self.set_lazy(choice);
            }
        }
        Ok(())
    }

    /// One copy of a repeat's body past the fewest it needs.
    fn emit_copy(
        &mut self,
        body: &SyntaxNode,
        behind: bool,
        follow: Option<&CharacterSet>,
        progress: Option<usize>,
    ) -> Result<(), PatternError> {
        self.forget_groups(body)?;
        if let Some(note) = progress {
            self.push(Step::Note(note))?;
            self.progress.push(note);
        }
        self.emit(body, behind, follow)?;
        if let Some(note) = progress {
            // Inside too: whether it passes depends on whether the copy read anything.
            self.push(Step::Advanced(note))?;
            self.progress.pop();
        }
        Ok(())
    }

    /// JavaScript forgets what a repeat's groups captured at the start of each repetition.
    fn forget_groups(&mut self, body: &SyntaxNode) -> Result<(), PatternError> {
        if let Some((first, last)) = groups_of(body) {
            self.push(Step::Forget {
                first: first * 2,
                last: last * 2 + 1,
            })?;
        }
        Ok(())
    }
}

struct Repetition<'a> {
    min: usize,
    max: Option<usize>,
    greedy: bool,
    body: &'a SyntaxNode,
    behind: bool,
    follow: Option<&'a CharacterSet>,
}

/// The first and the last capturing group inside a node.
fn groups_of(node: &SyntaxNode) -> Option<(usize, usize)> {
    let of_all = |nodes: &[SyntaxNode]| {
        nodes
            .iter()
            .filter_map(groups_of)
            .reduce(|all, one| (all.0.min(one.0), all.1.max(one.1)))
    };
    match node {
        SyntaxNode::Group { index, body } => {
            let inner = groups_of(body).map_or(*index, |(_, last)| last);
            Some((*index, inner.max(*index)))
        }
        SyntaxNode::Repeat { body, .. } | SyntaxNode::Lookaround { body, .. } => groups_of(body),
        SyntaxNode::Alternation(nodes) | SyntaxNode::Sequence(nodes) => of_all(nodes),
        _ => None,
    }
}
