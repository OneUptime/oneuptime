//! A pattern run as JavaScript's own engines run it: one way through it after the other, and back
//! to the last choice where a way ends.
//!
//! This is for what `regex-automata` cannot run in a script: look-aheads, look-behinds and parts
//! that refer back to a group. What is still to be tried is kept on a list ([`Try`]) and not on the
//! thread's stack, so a part may repeat as often as a text is long. How long it may take is up to
//! [`Visits`]: for a script, until its time is over.
//!
//! What it finds is what ECMAScript says: a repetition forgets what its groups captured in the one
//! before, and fails when it reads nothing and need not be there; a look-around that holds is not
//! tried another way; the body of a look-behind is read backwards from where it is asked.

use crate::error::SandboxError;
use crate::js::heap::{self, Charged};
use crate::js::regexp::MatchGroups;
use crate::js::regexp_backtrack::{AnchorKind, Flags, Node};
use crate::js::regexp_case::CaseMatching;
use crate::js::regexp_linear::{
    assertion_holds, can_leave_out_a_group, can_match_nothing, char_after, char_before, Atom, First,
};
use crate::js::regexp_visits::{too_long, Visits};
use std::collections::HashMap;

/// How much memory what is still to be tried may take: as much as V8 gives it.
const MAX_BYTES_TO_TRY: usize = 64 * 1024 * 1024;
/// How many of them there is room for at first.
const FIRST_TRIES: usize = 64;
/// After how many visits they are paid for.
const VISITS_AT_ONCE: usize = 4_096;
/// How many bytes are compared in the time of a visit.
const BYTES_PER_VISIT: usize = 8;
/// How many of the atoms before it a new one is compared with, to be kept once.
const ATOMS_COMPARED: usize = 16;
/// How many steps are looked at to say what a part can start with.
const STEPS_LOOKED_AT: usize = 64;
/// What a slot holds that nothing was written to, and how often a part may repeat that has no most.
const NONE: u32 = u32::MAX;

/// What one step of a pattern does. Places in a text, in bytes, and steps have four bytes here: a
/// way through a long text leaves very many of them to try.
#[derive(Debug, Clone, Copy)]
enum Step {
    /// Reads this character, or one that the atom of this number matches.
    ReadChar {
        c: char,
        backwards: bool,
    },
    Read {
        atom: u32,
        backwards: bool,
    },
    /// Reads from `min` to `max` of them, as many as it can or as few. What the rest of the
    /// pattern can start with is at `then`, if that is known.
    ReadMany {
        atom: u32,
        min: u32,
        max: u32,
        greedy: bool,
        backwards: bool,
        then: u32,
    },
    /// The end of the pattern.
    Match,
    Jump(u32),
    /// On to both, the first one tried first.
    Split(u32, u32),
    /// The group of this number starts here, or ends.
    Starts(u32),
    Ends(u32),
    /// Forgets what the groups from the first to the last of these captured.
    Forget(u32, u32),
    /// `^`, `$`, `\b` or `\B`, with the `m` flag or without it.
    Assert(AnchorKind, bool),
    /// Reads what the group captured once more, or nothing when it has captured nothing.
    ReadAgain {
        group: u32,
        case: CaseMatching,
        backwards: bool,
    },
    /// The body of a look-around follows. One that must not match goes on at `after`.
    Look {
        holds: bool,
        behind: bool,
        after: u32,
    },
    /// The body has matched.
    LookHas {
        holds: bool,
    },
    /// The repetitions are counted from none on, in this slot.
    CountFromNone(u32),
    /// Another repetition, or on at `after`.
    Repeat {
        slot: u32,
        min: u32,
        max: u32,
        greedy: bool,
        after: u32,
    },
    /// A repetition starts here, and is counted when its slot counts.
    RepetitionStarts {
        slot: u32,
        counts: bool,
    },
    /// Fails when it has read nothing, and is not one of the first `min` of those that count.
    RepetitionEnds {
        slot: u32,
        min: u32,
    },
}

/// A pattern as steps, ready to be tried.
#[derive(Debug)]
pub(super) struct Tries {
    steps: Vec<Step>,
    atoms: Vec<Atom>,
    /// What can follow the steps that read many.
    then: Vec<First>,
    groups: u32,
    /// How many slots it has: one for each group, the whole match the first of them, and then one
    /// for each repetition that counts or must read something.
    slots: u32,
    /// What a match can start with; none when that is not known, or it can be empty.
    first: Option<First>,
    /// Whether a match starts where the text does.
    at_start: bool,
}

impl Tries {
    /// The pattern `root`, which has so many `groups`.
    pub(super) fn compile(root: &Node, groups: usize, flags: Flags, unicode: bool) -> Self {
        let groups = of_size(groups);
        let mut writer = Writer {
            unicode,
            refers_back: refers_back(root),
            steps: Vec::new(),
            atoms: Vec::new(),
            characters: HashMap::new(),
            slots: groups + 1,
        };
        writer.write(root, flags, false);
        writer.steps.push(Step::Match);
        let Writer {
            mut steps,
            atoms,
            slots,
            ..
        } = writer;
        let mut then = Vec::new();
        for place in 0..steps.len() {
            let mut follows = None;
            if let Step::ReadMany { backwards, .. } = steps[place] {
                follows = first_characters(&steps, &atoms, place + 1, backwards);
            }
            if let (Some(first), Step::ReadMany { then: at, .. }) = (follows, &mut steps[place]) {
                *at = of_size(then.len());
                then.push(first);
            }
        }
        let begins = steps.iter().find(|step| !matches!(step, Step::Starts(_)));
        Self {
            first: first_characters(&steps, &atoms, 0, false),
            at_start: matches!(begins, Some(Step::Assert(AnchorKind::Start, false))),
            steps,
            atoms,
            then,
            groups,
            slots,
        }
    }

    /// The first match from `from` on, or only one that starts there when `anchored`, and where its
    /// groups are.
    pub(super) fn match_at(
        &self,
        text: &str,
        from: usize,
        anchored: bool,
        visits: &mut Visits<'_>,
    ) -> Result<Option<MatchGroups>, SandboxError> {
        if from > text.len() {
            return Ok(None);
        }
        // Four bytes are enough for a place in any text that a script or a page can hold.
        if of_size(text.len()) == NONE {
            return Err(too_long());
        }
        let mut runner = Runner {
            pattern: self,
            text,
            visits,
            visited: 0,
            slots: vec![(NONE, NONE); self.slots as usize],
            held_at: vec![0; self.slots as usize],
            choices: 1,
            left: Vec::new(),
            looks: Vec::new(),
            memory: Charged::new(0),
        };
        let found = runner.find(text.ceil_char_boundary(from), anchored)?;
        let visited = runner.visited;
        runner.visits.spend(visited)?;
        Ok(found.map(|(start, end)| {
            let mut groups = runner.groups();
            groups[0] = Some((start, end));
            groups
        }))
    }
}

/// A count or a place in four bytes; [`NONE`] for one that is too large.
fn of_size(size: usize) -> u32 {
    u32::try_from(size).unwrap_or(NONE)
}

fn is_single_char_atom(node: &Node) -> bool {
    matches!(node, Node::Literal(_) | Node::Dot | Node::CharClass(_))
}

/// Whether a part never reads a character.
fn reads_nothing(node: &Node) -> bool {
    match node {
        Node::Empty | Node::Anchor(_) | Node::Lookaround { .. } => true,
        Node::Literal(_) | Node::Dot | Node::CharClass(_) | Node::Backref(_) => false,
        Node::Seq(nodes) | Node::Alt(nodes) => nodes.iter().all(reads_nothing),
        Node::Group { body, .. } | Node::Modified { body, .. } => reads_nothing(body),
        Node::Repeat { body, max, .. } => *max == Some(0) || reads_nothing(body),
    }
}

/// Whether a part refers back to a group.
fn refers_back(node: &Node) -> bool {
    match node {
        Node::Backref(_) => true,
        Node::Empty | Node::Anchor(_) => false,
        Node::Literal(_) | Node::Dot | Node::CharClass(_) => false,
        Node::Seq(nodes) | Node::Alt(nodes) => nodes.iter().any(refers_back),
        Node::Group { body, .. }
        | Node::Modified { body, .. }
        | Node::Lookaround { body, .. }
        | Node::Repeat { body, .. } => refers_back(body),
    }
}

/// Writes a pattern as steps.
struct Writer {
    unicode: bool,
    /// Whether any part of the pattern refers back to a group.
    refers_back: bool,
    steps: Vec<Step>,
    atoms: Vec<Atom>,
    /// The number of the atom of each character, with its other case or without.
    characters: HashMap<(char, bool), u32>,
    slots: u32,
}

impl Writer {
    fn next(&self) -> u32 {
        of_size(self.steps.len())
    }

    /// Writes a step whose target is not known yet, and says where it is.
    fn push(&mut self, step: Step) -> usize {
        self.steps.push(step);
        self.steps.len() - 1
    }

    fn slot(&mut self) -> u32 {
        self.slots += 1;
        self.slots - 1
    }

    fn write(&mut self, node: &Node, flags: Flags, backwards: bool) {
        match node {
            Node::Empty => {}
            Node::Literal(c) if !flags.ignore_case => {
                self.push(Step::ReadChar { c: *c, backwards });
            }
            Node::Literal(_) | Node::Dot | Node::CharClass(_) => {
                let atom = self.atom(node, flags);
                self.push(Step::Read { atom, backwards });
            }
            Node::Anchor(kind) => {
                self.push(Step::Assert(*kind, flags.multiline));
            }
            Node::Seq(nodes) if backwards => {
                for node in nodes.iter().rev() {
                    self.write(node, flags, backwards);
                }
            }
            Node::Seq(nodes) => {
                for node in nodes {
                    self.write(node, flags, backwards);
                }
            }
            Node::Alt(branches) => {
                let mut jumps = Vec::new();
                for (place, branch) in branches.iter().enumerate() {
                    if place + 1 == branches.len() {
                        self.write(branch, flags, backwards);
                        break;
                    }
                    let split = self.push(Step::Match);
                    let first = self.next();
                    self.write(branch, flags, backwards);
                    jumps.push(self.push(Step::Match));
                    self.steps[split] = Step::Split(first, self.next());
                }
                for jump in jumps {
                    self.steps[jump] = Step::Jump(self.next());
                }
            }
            Node::Group { index, body } => {
                let captures = index.map(of_size);
                if let Some(group) = captures {
                    self.push(match backwards {
                        true => Step::Ends(group),
                        false => Step::Starts(group),
                    });
                }
                self.write(body, flags, backwards);
                if let Some(group) = captures {
                    self.push(match backwards {
                        true => Step::Starts(group),
                        false => Step::Ends(group),
                    });
                }
            }
            Node::Modified { flags, body } => self.write(body, *flags, backwards),
            Node::Lookaround {
                positive: holds,
                behind,
                body,
            } => {
                let look = self.push(Step::Match);
                self.write(body, flags, *behind);
                self.push(Step::LookHas { holds: *holds });
                self.steps[look] = Step::Look {
                    holds: *holds,
                    behind: *behind,
                    after: self.next(),
                };
            }
            Node::Backref(group) => {
                self.push(Step::ReadAgain {
                    group: of_size(*group),
                    case: CaseMatching::of(flags.ignore_case, self.unicode),
                    backwards,
                });
            }
            Node::Repeat { .. } => self.write_repeat(node, flags, backwards),
        }
    }

    fn write_repeat(&mut self, repeat: &Node, flags: Flags, backwards: bool) {
        let Node::Repeat {
            body,
            min,
            max,
            greedy,
            capture_start,
            capture_end,
        } = repeat
        else {
            return;
        };
        let (min, max, greedy) = (of_size(*min), max.map_or(NONE, of_size), *greedy);
        if max == 0 {
            return;
        }
        if is_single_char_atom(body) {
            let atom = self.atom(body, flags);
            self.push(Step::ReadMany {
                atom,
                min,
                max,
                greedy,
                backwards,
                then: NONE,
            });
            return;
        }
        if min == 0 && reads_nothing(body) {
            return;
        }
        if max == 1 && min == 1 || reads_nothing(body) {
            // What reads nothing says the same each time.
            self.write(body, flags, backwards);
            return;
        }
        // A group that each repetition captures again needs not be forgotten, when no part looks.
        let is_seen = self.refers_back || can_leave_out_a_group(body);
        let forgets = (capture_start <= capture_end && is_seen)
            .then_some(Step::Forget(of_size(*capture_start), of_size(*capture_end)));
        let must_read = can_match_nothing(body);
        let split = |first: u32, after: u32| match greedy {
            true => Step::Split(first, after),
            false => Step::Split(after, first),
        };
        if min == 1 && max == NONE && !must_read {
            let again = self.next();
            self.steps.extend(forgets);
            self.write(body, flags, backwards);
            let after = self.next() + 1;
            self.push(split(again, after));
            return;
        }
        let counts = min > 0 || (max != 1 && max != NONE);
        let slot = (counts || must_read).then(|| self.slot());
        if let (true, Some(slot)) = (counts, slot) {
            self.push(Step::CountFromNone(slot));
        }
        let again = self.push(Step::Match);
        if let Some(slot) = slot {
            self.push(Step::RepetitionStarts { slot, counts });
        }
        self.steps.extend(forgets);
        self.write(body, flags, backwards);
        if let (true, Some(slot)) = (must_read, slot) {
            self.push(Step::RepetitionEnds { slot, min });
        }
        if max != 1 {
            self.push(Step::Jump(of_size(again)));
        }
        let after = self.next();
        self.steps[again] = match slot.filter(|_| counts) {
            Some(slot) => Step::Repeat {
                slot,
                min,
                max,
                greedy,
                after,
            },
            None => split(of_size(again) + 1, after),
        };
    }

    /// The number of the atom that `node` is.
    fn atom(&mut self, node: &Node, flags: Flags) -> u32 {
        let character = match node {
            Node::Literal(c) => Some((*c, flags.ignore_case)),
            _ => None,
        };
        if let Some(known) = character.and_then(|character| self.characters.get(&character)) {
            return *known;
        }
        let atom = Atom::of(node, flags, self.unicode);
        let last = self.atoms.len().saturating_sub(ATOMS_COMPARED);
        let known = self.atoms[last..].iter().position(|known| *known == atom);
        let place = known.map_or(self.atoms.len(), |place| last + place);
        if known.is_none() {
            self.atoms.push(atom);
        }
        let number = of_size(place);
        if let Some(character) = character {
            self.characters.insert(character, number);
        }
        number
    }
}

/// What the steps from `from` on can read first, `backwards` or not; none when they may read
/// nothing, or that is not easily said.
fn first_characters(steps: &[Step], atoms: &[Atom], from: usize, backwards: bool) -> Option<First> {
    let mut first = First::default();
    let mut seen = Vec::new();
    let mut left = vec![of_size(from)];
    while let Some(step) = left.pop() {
        if seen.contains(&step) {
            continue;
        }
        if seen.len() == STEPS_LOOKED_AT {
            return None;
        }
        seen.push(step);
        match steps[step as usize] {
            Step::Match | Step::LookHas { .. } | Step::ReadAgain { .. } => return None,
            Step::ReadChar { c, .. } => first.add_character(c),
            Step::Read { atom, .. } => first.add(&atoms[atom as usize]),
            Step::ReadMany { atom, min, .. } => {
                first.add(&atoms[atom as usize]);
                left.extend((min == 0).then_some(step + 1));
            }
            Step::Jump(to) => left.push(to),
            Step::Split(one, other) => left.extend([one, other]),
            Step::Look {
                holds,
                behind,
                after,
            } => {
                // What must be there is what its body starts with.
                let body = (holds && behind == backwards)
                    .then(|| first_characters(steps, atoms, step as usize + 1, backwards));
                match body.flatten() {
                    Some(body) => first.join(body),
                    None => left.push(after),
                }
            }
            Step::Repeat { after, .. } => left.extend([step + 1, after]),
            _ => left.push(step + 1),
        }
    }
    Some(first)
}

/// What is still to be tried, or to be put back before what was left before it is.
#[derive(Debug, Clone, Copy)]
enum Try {
    /// On from this step at this place.
    On { step: u32, place: u32 },
    /// This step gives a character back, down to the place `least`.
    Fewer { step: u32, place: u32, least: u32 },
    /// This step reads one character more, and so many at most.
    More { step: u32, place: u32, left: u32 },
    /// This slot held this.
    Held { slot: u32, held: (u32, u32) },
    /// No other way through the body of the last look-around.
    LookEnds,
}

/// Tries the ways through a pattern from one place in a text after the other.
struct Runner<'a, 'h> {
    pattern: &'a Tries,
    text: &'a str,
    visits: &'a mut Visits<'h>,
    /// The visits that are not paid for yet.
    visited: usize,
    /// Where each group starts and ends, and how often each repetition was there and where the last
    /// one started.
    slots: Vec<(u32, u32)>,
    /// How many choices there had been when what each slot held was noted.
    held_at: Vec<u64>,
    choices: u64,
    left: Vec<Try>,
    /// The look-arounds whose bodies are being tried: how much was left before each, and where it
    /// was asked.
    looks: Vec<(usize, u32)>,
    memory: Charged,
}

impl Runner<'_, '_> {
    /// Where the first match from `start` on is, or one that starts there when `anchored`.
    fn find(
        &mut self,
        mut start: usize,
        anchored: bool,
    ) -> Result<Option<(usize, usize)>, SandboxError> {
        let (pattern, text) = (self.pattern, self.text);
        loop {
            if let (false, Some(first)) = (anchored, pattern.first) {
                let skipped_from = start;
                while let Some(c) = char_after(text, start).filter(|c| !first.holds(*c)) {
                    start += c.len_utf8();
                }
                self.visited += (start - skipped_from) / BYTES_PER_VISIT;
            }
            if let Some(end) = self.run(of_size(start))? {
                return Ok(Some((start, end as usize)));
            }
            match char_after(text, start) {
                Some(c) if !anchored && !pattern.at_start => start += c.len_utf8(),
                _ => return Ok(None),
            }
        }
    }

    /// Where the match that starts at `start` ends.
    fn run(&mut self, start: u32) -> Result<Option<u32>, SandboxError> {
        let (mut step, mut place) = (0, start);
        self.left.clear();
        loop {
            self.visited += 1;
            if self.visited >= VISITS_AT_ONCE {
                self.visits.spend(std::mem::take(&mut self.visited))?;
            }
            let goes_on = match self.pattern.steps[step as usize] {
                Step::Match => return Ok(Some(place)),
                Step::ReadChar { c, backwards } => {
                    let read = self.beside(place, backwards).filter(|beside| *beside == c);
                    read.map(|c| (step + 1, past(c, place, backwards)))
                }
                Step::Read { atom, backwards } => {
                    self.read(atom, place, backwards).map(|at| (step + 1, at))
                }
                Step::ReadMany { .. } => self.read_many(step, place)?.map(|at| (step + 1, at)),
                Step::Jump(to) => Some((to, place)),
                Step::Split(one, other) => {
                    self.leave(Try::On { step: other, place })?;
                    Some((one, place))
                }
                Step::Starts(group) => {
                    let (_, end) = self.slots[group as usize];
                    self.write(group, (place, end))?;
                    Some((step + 1, place))
                }
                Step::Ends(group) => {
                    let (start, _) = self.slots[group as usize];
                    self.write(group, (start, place))?;
                    Some((step + 1, place))
                }
                Step::Forget(first, last) => {
                    self.visited += (last - first) as usize / BYTES_PER_VISIT;
                    for group in first..=last {
                        self.write(group, (NONE, NONE))?;
                    }
                    Some((step + 1, place))
                }
                Step::Assert(kind, multiline) => {
                    assertion_holds(kind, multiline, self.text, place as usize)
                        .then_some((step + 1, place))
                }
                Step::ReadAgain {
                    group,
                    case,
                    backwards,
                } => self
                    .read_again(group, case, place, backwards)
                    .map(|at| (step + 1, at)),
                Step::Look { holds, after, .. } => {
                    self.looks.push((self.left.len(), place));
                    if !holds {
                        self.leave(Try::On { step: after, place })?;
                    }
                    self.leave(Try::LookEnds)?;
                    Some((step + 1, place))
                }
                Step::LookHas { holds } => {
                    let Some((before, asked_at)) = self.looks.pop() else {
                        return Ok(None);
                    };
                    self.end_look(before, holds);
                    holds.then_some((step + 1, asked_at))
                }
                Step::CountFromNone(slot) => {
                    let (_, started) = self.slots[slot as usize];
                    self.write(slot, (0, started))?;
                    Some((step + 1, place))
                }
                Step::Repeat {
                    slot,
                    min,
                    max,
                    greedy,
                    after,
                } => {
                    let (count, _) = self.slots[slot as usize];
                    let (one, other) = match greedy {
                        true => (step + 1, after),
                        false => (after, step + 1),
                    };
                    if count >= min && count < max {
                        self.leave(Try::On { step: other, place })?;
                        Some((one, place))
                    } else if count < min {
                        Some((step + 1, place))
                    } else {
                        Some((after, place))
                    }
                }
                Step::RepetitionStarts { slot, counts } => {
                    let (count, _) = self.slots[slot as usize];
                    self.write(slot, (count.saturating_add(u32::from(counts)), place))?;
                    Some((step + 1, place))
                }
                Step::RepetitionEnds { slot, min } => {
                    let (count, started) = self.slots[slot as usize];
                    let may_be_empty = min > 0 && count <= min;
                    (may_be_empty || started != place).then_some((step + 1, place))
                }
            };
            (step, place) = match goes_on {
                Some(on) => on,
                None => match self.back() {
                    Some(on) => on,
                    None => return Ok(None),
                },
            };
        }
    }

    /// Goes back to the last choice: the step and the place to go on from. None when nothing is
    /// left to try.
    fn back(&mut self) -> Option<(u32, u32)> {
        self.choices += 1;
        while let Some(last) = self.left.pop() {
            self.visited += 1;
            match last {
                Try::On { step, place } => return Some((step, place)),
                Try::Fewer { step, place, least } => {
                    if let Some(place) = self.give_back(step, place, least) {
                        if place != least {
                            self.left.push(Try::Fewer { step, place, least });
                        }
                        return Some((step + 1, place));
                    }
                }
                Try::More { step, place, left } => {
                    let Step::ReadMany {
                        atom, backwards, ..
                    } = self.pattern.steps[step as usize]
                    else {
                        continue;
                    };
                    let Some(place) = self.read(atom, place, backwards) else {
                        continue;
                    };
                    if left > 1 {
                        let left = left - 1;
                        self.left.push(Try::More { step, place, left });
                    }
                    return Some((step + 1, place));
                }
                Try::Held { slot, held } => self.slots[slot as usize] = held,
                Try::LookEnds => {
                    self.looks.pop();
                }
            }
        }
        None
    }

    /// The body of a look-around has matched, before which so much was left to try. One that holds
    /// is not tried another way, and one that must not match goes back to what was before it.
    fn end_look(&mut self, before: usize, holds: bool) {
        self.choices += 1;
        if holds {
            let mut kept = before;
            for place in before..self.left.len() {
                if matches!(self.left[place], Try::Held { .. }) {
                    self.left.swap(kept, place);
                    kept += 1;
                }
            }
            self.left.truncate(kept);
        } else {
            for last in self.left.drain(before..).rev() {
                if let Try::Held { slot, held } = last {
                    self.slots[slot as usize] = held;
                }
            }
        }
    }

    /// Notes a choice, to come back to.
    fn leave(&mut self, choice: Try) -> Result<(), SandboxError> {
        self.choices += 1;
        self.note(choice)
    }

    /// Writes to a slot, and notes what it held, unless that was noted since the last choice.
    fn write(&mut self, slot: u32, value: (u32, u32)) -> Result<(), SandboxError> {
        let place = slot as usize;
        let held = self.slots[place];
        if held == value {
            return Ok(());
        }
        if self.held_at[place] != self.choices {
            self.held_at[place] = self.choices;
            self.note(Try::Held { slot, held })?;
        }
        self.slots[place] = value;
        Ok(())
    }

    fn note(&mut self, noted: Try) -> Result<(), SandboxError> {
        if self.left.len() == self.left.capacity() {
            let more = (2 * self.left.capacity()).max(FIRST_TRIES);
            let bytes = more * size_of::<Try>();
            if bytes > MAX_BYTES_TO_TRY {
                return Err(SandboxError::RuntimeError(
                    "RangeError: Maximum call stack size exceeded".to_string(),
                ));
            }
            if !heap::may_write(bytes) {
                return Err(heap::out_of_room(bytes));
            }
            self.memory.change(bytes);
            self.left.reserve_exact(more - self.left.len());
        }
        self.left.push(noted);
        Ok(())
    }

    /// The character that is read from `place` on.
    fn beside(&self, place: u32, backwards: bool) -> Option<char> {
        match backwards {
            true => char_before(self.text, place as usize),
            false => char_after(self.text, place as usize),
        }
    }

    /// Where that one ends, when the atom matches it.
    fn read(&self, atom: u32, place: u32, backwards: bool) -> Option<u32> {
        let atom = &self.pattern.atoms[atom as usize];
        let read = self.beside(place, backwards).filter(|c| atom.reads(*c));
        read.map(|c| past(c, place, backwards))
    }

    /// How far the [`Step::ReadMany`] at `step` reads that has read up to `place`, when it gives
    /// back as few characters as the rest of the pattern needs, one at least.
    fn give_back(&mut self, step: u32, place: u32, least: u32) -> Option<u32> {
        let Step::ReadMany {
            backwards, then, ..
        } = self.pattern.steps[step as usize]
        else {
            return None;
        };
        let then = self.pattern.then.get(then as usize);
        let mut at = place;
        while at != least {
            self.visited += 1;
            let given_back = self.beside(at, !backwards)?;
            at = past(given_back, at, !backwards);
            if then.is_none_or(|then| then.holds(given_back)) {
                return Some(at);
            }
        }
        None
    }

    /// Does the [`Step::ReadMany`] at `step`: how far it reads first.
    fn read_many(&mut self, step: u32, place: u32) -> Result<Option<u32>, SandboxError> {
        let Step::ReadMany {
            atom,
            min,
            max,
            greedy,
            backwards,
            then,
        } = self.pattern.steps[step as usize]
        else {
            return Ok(None);
        };
        let atom = &self.pattern.atoms[atom as usize];
        let (least, count) = atom.read_many(self.text, place as usize, min as usize, backwards);
        if count < min as usize {
            self.visited += count;
            return Ok(None);
        }
        let (mut at, least) = (of_size(least), of_size(least));
        if greedy {
            let more = (max - min) as usize;
            let (end, more) = atom.read_many(self.text, least as usize, more, backwards);
            self.visited += count + more;
            at = of_size(end);
        }
        if greedy && at != least {
            let then = self.pattern.then.get(then as usize);
            if then.is_none_or(|then| then.shares(atom)) {
                self.leave(Try::Fewer {
                    step,
                    place: at,
                    least,
                })?;
            }
        } else if !greedy && max > min {
            let left = max - min;
            self.leave(Try::More {
                step,
                place: at,
                left,
            })?;
        }
        Ok(Some(at))
    }

    /// Where what the group captured ends that is there again; `place` when it captured nothing.
    fn read_again(
        &mut self,
        group: u32,
        case: CaseMatching,
        place: u32,
        backwards: bool,
    ) -> Option<u32> {
        // The parser writes the group 0 for a name that no group has.
        let (start, end) = *self.slots.get(group as usize).filter(|_| group > 0)?;
        if start == NONE || end == NONE {
            return Some(place);
        }
        let captured = &self.text[start as usize..end as usize];
        self.visited += captured.len() / BYTES_PER_VISIT;
        let (before, after) = self.text.split_at(place as usize);
        let length = match (case, backwards) {
            (CaseMatching::Exact, true) => before.ends_with(captured).then_some(captured.len()),
            (CaseMatching::Exact, false) => after.starts_with(captured).then_some(captured.len()),
            (_, true) => length_again(captured.chars().rev(), before.chars().rev(), case),
            (_, false) => length_again(captured.chars(), after.chars(), case),
        };
        length.map(of_size).map(|length| match backwards {
            true => place - length,
            false => place + length,
        })
    }

    /// Where each group is.
    fn groups(&self) -> MatchGroups {
        let groups = self.pattern.groups as usize + 1;
        let place_of = |(start, end): &(u32, u32)| {
            (*start != NONE && *end != NONE).then_some((*start as usize, *end as usize))
        };
        self.slots[..groups].iter().map(place_of).collect()
    }
}

/// The place on the other side of a character that is read from `place` on.
fn past(c: char, place: u32, backwards: bool) -> u32 {
    let length = of_size(c.len_utf8());
    match backwards {
        true => place - length,
        false => place + length,
    }
}

/// How many bytes of `text` match the characters of `captured`; none when some do not.
fn length_again(
    captured: impl Iterator<Item = char>,
    mut text: impl Iterator<Item = char>,
    case: CaseMatching,
) -> Option<usize> {
    let mut length = 0;
    for expected in captured {
        length += text
            .next()
            .filter(|c| case.matches(expected, *c))?
            .len_utf8();
    }
    Some(length)
}
