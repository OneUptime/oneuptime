//! The functions of a window of profiles, each with its part of the window, and what changed of
//! them between two windows: what the Profiler's lists and comparisons and OneUptime AI's tools
//! say (`ProfileAggregationService.buildFunctionList`, `Utils/Profiles/ProfileComparison.ts`).
//!
//! A function is its name and its file. Its lines move with every deploy, the very thing two
//! windows are compared across.

use crate::profile_frames::{frame_origin, FrameOrigin, ProfileFrame};
use crate::profile_stacks::{ProfileStack, ProfileWindow, WindowTotals};
use ou_db_ch::ClickHouseError;
use std::cmp::{Ordering, Reverse};
use std::collections::HashMap;

/// How many functions of the application's own a list keeps, whatever it is sorted by and
/// wherever it ends: a parser whose time all goes to the runtime's own JSON code has no time of
/// its own, and is the code to change.
const OWN_CODE_LEADERS: usize = 10;

/// The change of a share, in percentage points, below which it is noise: two windows of a service
/// that does the same all day differ by about as much.
const NOISE_POINTS: f64 = 0.5;

/// The fewest samples of a window whose shares are compared: with fewer, one sample moves them by
/// whole points.
const FEWEST_COMPARED_SAMPLES: u64 = 50;

/// How much of a window's `total` a `value` of it is, 0 to 100.
pub fn share_of(value: u64, total: u64) -> f64 {
    match total {
        0 => 0.0,
        _ => value as f64 / total as f64 * 100.0,
    }
}

/// A function's part of a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionPart {
    /// Its name.
    pub function: String,
    /// Its file, "" when the profiler did not know it.
    pub file: String,
    /// The line it was at in the heaviest stack it is in, 0 when that is not known.
    pub line: u32,
    /// The type the profiler gave it there.
    pub frame_type: String,
    /// Whose code it is.
    pub origin: FrameOrigin,
    /// The value of the stacks that end in it: what it took itself.
    pub self_value: u64,
    /// The value of the stacks it is in, each once however often the function calls itself.
    pub total_value: u64,
    /// The samples of those stacks.
    pub sample_count: u64,
    /// The value of the stacks in which it is the application's own function nearest the leaf:
    /// what it took itself and in the code of libraries, the runtime and the system it calls.
    pub own_value: u64,
}

/// What a list of functions is sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionSort {
    /// What they took themselves.
    SelfValue,
    /// What they and all they call took.
    TotalValue,
    /// How many samples they are in.
    SampleCount,
    /// What the application's own took with the code of others it calls.
    OwnValue,
}

impl FunctionSort {
    /// The sort a request names: what the functions took themselves when it names no other.
    pub fn named(name: Option<&str>) -> Self {
        match name {
            Some("totalValue") => Self::TotalValue,
            Some("sampleCount") => Self::SampleCount,
            Some("ownValue") => Self::OwnValue,
            _ => Self::SelfValue,
        }
    }

    const fn size(self, part: &FunctionPart) -> (u64, u64) {
        match self {
            Self::SelfValue => (part.self_value, 0),
            Self::TotalValue => (part.total_value, 0),
            Self::SampleCount => (part.sample_count, 0),
            // Most functions are not the application's own, and have none.
            Self::OwnValue => (part.own_value, part.self_value),
        }
    }
}

/// The functions of a window's stacks, counted stack by stack.
#[derive(Debug, Default)]
pub struct ProfileFunctions {
    parts: Vec<FunctionPart>,
    /// Which stack each was last counted in, by its number.
    last_stack: Vec<usize>,
    /// Where each is in the two lists, by [`ProfileFrame::place`].
    at: HashMap<Box<str>, usize>,
    stacks: usize,
}

impl ProfileFunctions {
    /// Reads the functions of a window, and what all its samples hold.
    pub async fn read(window: &ProfileWindow<'_>) -> Result<(Self, WindowTotals), ClickHouseError> {
        let mut functions = Self::default();
        let totals = window.read(|stack| functions.count(stack)).await?;
        Ok((functions, totals))
    }

    /// Counts a stack. The heaviest are counted first: a function is said to be at the line of
    /// the first it is in.
    pub fn count(&mut self, stack: &ProfileStack) {
        self.stacks += 1;
        let mut is_own_code_counted = false;
        for (depth, (frame, frame_type)) in stack.frames().enumerate() {
            let at = self.place_of(&frame, frame_type);
            let part = &mut self.parts[at];
            if depth == 0 {
                part.self_value = part.self_value.saturating_add(stack.value);
            }
            if !is_own_code_counted {
                let origin = match part.frame_type == frame_type {
                    true => part.origin,
                    false => frame_origin(frame.file, frame.function, frame_type),
                };
                if origin == FrameOrigin::Own {
                    part.own_value = part.own_value.saturating_add(stack.value);
                    is_own_code_counted = true;
                }
            }
            if self.last_stack[at] != self.stacks {
                self.last_stack[at] = self.stacks;
                part.total_value = part.total_value.saturating_add(stack.value);
                part.sample_count = part.sample_count.saturating_add(stack.samples);
            }
        }
    }

    /// Where the function of `frame` is in the lists, put there when it is new.
    fn place_of(&mut self, frame: &ProfileFrame<'_>, frame_type: &str) -> usize {
        if let Some(at) = self.at.get(frame.place) {
            return *at;
        }
        let at = self.parts.len();
        self.at.insert(frame.place.into(), at);
        self.last_stack.push(0);
        self.parts.push(FunctionPart {
            function: frame.function.to_owned(),
            file: frame.file.to_owned(),
            line: frame.line,
            frame_type: frame_type.to_owned(),
            origin: frame_origin(frame.file, frame.function, frame_type),
            self_value: 0,
            total_value: 0,
            sample_count: 0,
            own_value: 0,
        });
        at
    }

    /// Every function there is, as they were met: those of the heaviest stack first.
    pub fn into_parts(self) -> Vec<FunctionPart> {
        self.parts
    }

    /// The first `limit` functions by `sort`, and after them those of the ten of the
    /// application's own with the most own-code time that are not among them.
    pub fn first(self, limit: usize, sort: FunctionSort) -> Vec<FunctionPart> {
        let mut parts = self.parts;
        parts.sort_by_key(|part| Reverse(sort.size(part)));
        with_own_code_leaders(
            parts,
            limit,
            |part| part.own_value > 0,
            |part, other| other.own_value.cmp(&part.own_value),
        )
    }
}

/// The first `limit` of `sorted`, and after them those of the first [`OWN_CODE_LEADERS`] of what
/// `may_lead`, in `order`, that are not among them.
fn with_own_code_leaders<T: Clone>(
    mut sorted: Vec<T>,
    limit: usize,
    may_lead: impl Fn(&T) -> bool,
    order: impl Fn(&T, &T) -> Ordering,
) -> Vec<T> {
    let mut leaders: Vec<(usize, &T)> = sorted
        .iter()
        .enumerate()
        .filter(|(_, item)| may_lead(item))
        .collect();
    leaders.sort_by(|(_, item), (_, other)| order(item, other));
    let left_out: Vec<T> = leaders
        .into_iter()
        .take(OWN_CODE_LEADERS)
        .filter(|(at, _)| *at >= limit)
        .map(|(_, item)| item.clone())
        .collect();
    sorted.truncate(limit);
    sorted.extend(left_out);
    sorted
}

/// A function's part of one of two windows that are compared: a window in which a service did
/// twice the work took twice the time in every function, and nothing in it got slower, so each is
/// a share of all the samples of its own window, 0 to 100.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ComparedPart {
    /// [`FunctionPart::self_value`].
    pub self_value: u64,
    /// [`FunctionPart::total_value`].
    pub total_value: u64,
    /// [`FunctionPart::sample_count`].
    pub sample_count: u64,
    /// [`FunctionPart::own_value`].
    pub own_value: u64,
    /// The share of what it took itself.
    pub self_share: f64,
    /// The share of what it and all it calls took.
    pub total_share: f64,
    /// The share of its own-code time.
    pub own_share: f64,
}

impl ComparedPart {
    fn of(part: &FunctionPart, window: &WindowTotals) -> Self {
        Self {
            self_value: part.self_value,
            total_value: part.total_value,
            sample_count: part.sample_count,
            own_value: part.own_value,
            self_share: share_of(part.self_value, window.value),
            total_share: share_of(part.total_value, window.value),
            own_share: share_of(part.own_value, window.value),
        }
    }
}

/// Which way a function's self share went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// It grew.
    Slower,
    /// It shrank.
    Faster,
    /// It grew from nothing: the function was not there before.
    New,
    /// It shrank to nothing: the function is no longer there.
    Gone,
    /// It moved by less than half a point: noise.
    Same,
}

impl Direction {
    /// As an answer writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Slower => "slower",
            Self::Faster => "faster",
            Self::New => "new",
            Self::Gone => "gone",
            Self::Same => "same",
        }
    }
}

/// What changed of a function between two windows.
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionChange {
    /// Its name.
    pub function: String,
    /// Its file, "" when the profiler did not know it.
    pub file: String,
    /// Its line in the later window, or in the earlier when that says none.
    pub line: u32,
    /// The type of its frame there.
    pub frame_type: String,
    /// Whose code it is.
    pub origin: FrameOrigin,
    /// Its part of the earlier window, when it is in it.
    pub before: Option<ComparedPart>,
    /// Its part of the later window, when it is in it.
    pub after: Option<ComparedPart>,
    /// How its self share changed, in percentage points.
    pub self_share_change: f64,
    /// How its total share changed.
    pub total_share_change: f64,
    /// How its share of own-code time changed.
    pub own_share_change: f64,
    /// Which way its self share went.
    pub direction: Direction,
}

impl FunctionChange {
    fn between(
        earlier: Option<(&FunctionPart, &WindowTotals)>,
        later: Option<(&FunctionPart, &WindowTotals)>,
    ) -> Option<Self> {
        let (named, _) = later.or(earlier)?;
        let before = earlier.map(|(part, window)| ComparedPart::of(part, window));
        let after = later.map(|(part, window)| ComparedPart::of(part, window));
        let change = |share: fn(&ComparedPart) -> f64| {
            after.as_ref().map_or(0.0, share) - before.as_ref().map_or(0.0, share)
        };
        let parts = || later.into_iter().chain(earlier).map(|(part, _)| part);
        let line = parts().map(|part| part.line).find(|line| *line > 0);
        let frame_type = parts()
            .map(|part| part.frame_type.as_str())
            .find(|frame_type| !frame_type.is_empty());
        let self_share_change = change(|part| part.self_share);
        let took_time = |part: Option<ComparedPart>| part.is_some_and(|part| part.total_value > 0);
        let direction = if self_share_change.abs() < NOISE_POINTS {
            Direction::Same
        } else if !took_time(before) {
            Direction::New
        } else if !took_time(after) {
            Direction::Gone
        } else if self_share_change > 0.0 {
            Direction::Slower
        } else {
            Direction::Faster
        };
        Some(Self {
            function: named.function.clone(),
            file: named.file.clone(),
            line: line.unwrap_or(0),
            frame_type: frame_type.unwrap_or_default().to_owned(),
            origin: named.origin,
            before,
            after,
            self_share_change,
            total_share_change: change(|part| part.total_share),
            own_share_change: change(|part| part.own_share),
            direction,
        })
    }

    /// The order of a comparison: the larger of two changes first, and growth before shrinkage of
    /// the same size.
    fn order(&self, other: &Self, share: fn(&Self) -> f64) -> Ordering {
        let (mine, theirs) = (share(self), share(other));
        theirs
            .abs()
            .total_cmp(&mine.abs())
            .then_with(|| theirs.total_cmp(&mine))
    }

    fn name_order(&self, other: &Self) -> Ordering {
        (&self.function, &self.file).cmp(&(&other.function, &other.file))
    }

    /// Whether it is the application's own, and its own-code time moved by more than noise.
    pub fn moved_own_code(&self) -> bool {
        self.origin == FrameOrigin::Own && self.own_share_change.abs() >= NOISE_POINTS
    }
}

/// Whether both windows hold enough samples for their shares to be compared
/// (`isComparisonFooted`).
pub const fn are_comparable(before: &WindowTotals, after: &WindowTotals) -> bool {
    before.value > 0
        && before.samples >= FEWEST_COMPARED_SAMPLES
        && after.value > 0
        && after.samples >= FEWEST_COMPARED_SAMPLES
}

/// What changed of every function that is in one of two windows, each with what all its samples
/// hold, the largest change of a self share first (`compareProfileWindows`): it is that of the
/// code that changed, where the total share of every function above it grew by as much.
pub fn compare_functions(
    (earlier, before): (&ProfileFunctions, &WindowTotals),
    (later, after): (&ProfileFunctions, &WindowTotals),
) -> Vec<FunctionChange> {
    let gone = earlier
        .at
        .iter()
        .filter(|(place, _)| !later.at.contains_key(*place))
        .map(|(_, at)| (Some(at), None));
    let mut changes: Vec<FunctionChange> = later
        .at
        .iter()
        .map(|(place, at)| (earlier.at.get(place), Some(at)))
        .chain(gone)
        .filter_map(|(in_earlier, in_later)| {
            FunctionChange::between(
                in_earlier.map(|at| (&earlier.parts[*at], before)),
                in_later.map(|at| (&later.parts[*at], after)),
            )
        })
        .collect();
    let later_share = |change: &FunctionChange| change.after.map_or(0.0, |part| part.self_share);
    changes.sort_by(|one, other| {
        one.order(other, |change| change.self_share_change)
            .then_with(|| later_share(other).total_cmp(&later_share(one)))
            .then_with(|| one.name_order(other))
    });
    changes
}

/// The first `limit` of the `changes` that [`compare_functions`] answers with, and after them
/// those of the ten functions of the application's own whose own-code share moved most that are
/// not among them (`limitProfileComparison`).
pub fn first_changes(changes: Vec<FunctionChange>, limit: usize) -> Vec<FunctionChange> {
    with_own_code_leaders(
        changes,
        limit,
        FunctionChange::moved_own_code,
        |change, other| {
            change
                .order(other, |change| change.own_share_change)
                .then_with(|| change.name_order(other))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(frames: &[&str], value: u64, samples: u64) -> ProfileStack {
        ProfileStack {
            frames: frames.iter().map(|frame| (*frame).to_owned()).collect(),
            frame_types: Vec::new(),
            value,
            samples,
        }
    }

    fn functions(stacks: &[ProfileStack]) -> ProfileFunctions {
        let mut functions = ProfileFunctions::default();
        for stack in stacks {
            functions.count(stack);
        }
        functions
    }

    fn totals(stacks: &[ProfileStack]) -> WindowTotals {
        WindowTotals {
            value: stacks.iter().map(|stack| stack.value).sum(),
            samples: stacks.iter().map(|stack| stack.samples).sum(),
            truncated: false,
        }
    }

    fn compared(before: &[ProfileStack], after: &[ProfileStack]) -> Vec<FunctionChange> {
        compare_functions(
            (&functions(before), &totals(before)),
            (&functions(after), &totals(after)),
        )
    }

    /// A parser of the application's that calls the runtime's, `lines` further down in its file.
    fn window(lines: u32, parsing: u64, waiting: u64) -> Vec<ProfileStack> {
        let parse = format!("parseOrder@src/orders.ts:{}", 40 + lines);
        let handle = format!("handle@src/server.ts:{}", 10 + lines);
        let wait = format!("waitForOrder@src/server.ts:{}", 90 + lines);
        vec![
            stack(
                &["parse@node:internal/json:7", &parse, &handle],
                parsing,
                60,
            ),
            stack(&[&wait, &handle], waiting, 40),
        ]
    }

    #[test]
    fn a_function_is_counted_once_in_a_stack_whatever_lines_it_is_at() {
        let parts = functions(&[
            stack(
                &[
                    "walk@src/tree.ts:9",
                    "walk@src/tree.ts:12",
                    "main@src/app.ts:1",
                ],
                50,
                5,
            ),
            stack(
                &[
                    "query@/app/node_modules/pg/client.js:3",
                    "walk@src/tree.ts:30",
                    "main@src/app.ts:2",
                ],
                30,
                3,
            ),
            // Another function of that name.
            stack(&["walk@src/graph.ts:4", "main@src/app.ts:2"], 10, 1),
        ])
        .into_parts();
        let said: Vec<(&str, &str, u32, [u64; 4])> = parts
            .iter()
            .map(|part| {
                let values = [
                    part.self_value,
                    part.total_value,
                    part.sample_count,
                    part.own_value,
                ];
                (
                    part.function.as_str(),
                    part.file.as_str(),
                    part.line,
                    values,
                )
            })
            .collect();
        assert_eq!(
            said,
            [
                ("walk", "src/tree.ts", 9, [50, 80, 8, 80]),
                ("main", "src/app.ts", 1, [0, 90, 9, 0]),
                ("query", "/app/node_modules/pg/client.js", 3, [30, 30, 3, 0]),
                ("walk", "src/graph.ts", 4, [10, 10, 1, 10]),
            ]
        );
    }

    #[test]
    fn a_list_holds_the_own_code_that_takes_the_most_whatever_it_is_sorted_by() {
        let stacks: Vec<ProfileStack> = (0..12)
            .map(|at| {
                let library = format!("step{at}@/app/node_modules/pg/client.js:1");
                let own = format!("own{at}@src/app.ts:{}", at + 1);
                stack(&[&library, &own], 100 - at, 1)
            })
            .collect();
        let names = |parts: Vec<FunctionPart>| {
            let names: Vec<String> = parts.into_iter().map(|part| part.function).collect();
            names.join(" ")
        };
        assert_eq!(
            names(functions(&stacks).first(2, FunctionSort::named(None))),
            "step0 step1 own0 own1 own2 own3 own4 own5 own6 own7 own8 own9"
        );
        // Those that the list holds already are not there twice.
        assert_eq!(
            names(functions(&stacks).first(3, FunctionSort::named(Some("ownValue")))),
            "own0 own1 own2 own3 own4 own5 own6 own7 own8 own9"
        );
        assert_eq!(
            names(functions(&stacks[..1]).first(9, FunctionSort::named(Some("totalValue")))),
            "step0 own0"
        );
    }

    #[test]
    fn a_deploy_that_moves_every_line_changes_nothing() {
        let (before, after) = (window(0, 600, 400), window(1, 1_200, 800));
        let changes = compared(&before, &after);
        assert_eq!(changes.len(), 4);
        for change in &changes {
            assert_eq!(change.direction, Direction::Same, "{change:?}");
            assert!(change.before.is_some() && change.after.is_some());
        }
        let lines: Vec<(&str, u32)> = changes
            .iter()
            .map(|change| (change.function.as_str(), change.line))
            .collect();
        assert_eq!(
            lines,
            [
                ("parse", 7),
                ("waitForOrder", 91),
                ("handle", 11),
                ("parseOrder", 41),
            ]
        );
    }

    #[test]
    fn the_code_that_got_slower_is_named_though_a_library_took_the_time() {
        let mut before = window(0, 100, 900);
        before.push(stack(&["old@src/old.ts:1"], 1_000, 10));
        let mut after = window(3, 1_000, 900);
        after.push(stack(&["new@src/new.ts:1"], 97, 10));
        after.push(stack(&["small@src/new.ts:9"], 3, 1));
        let changes = compared(&before, &after);
        let points = |change: f64| (change * 100.0).round() / 100.0;
        let said = |changes: &[FunctionChange]| -> Vec<(String, &str, f64, f64)> {
            changes
                .iter()
                .map(|change| {
                    (
                        change.function.clone(),
                        change.direction.as_str(),
                        points(change.self_share_change),
                        points(change.own_share_change),
                    )
                })
                .collect()
        };
        let all = said(&changes);
        assert_eq!(
            all[..4],
            [
                ("old".to_owned(), "gone", -50.0, -50.0),
                ("parse".to_owned(), "slower", 45.0, 0.0),
                ("new".to_owned(), "new", 4.85, 4.85),
                // 3 of 2,000: there before or not, it is noise.
                ("small".to_owned(), "same", 0.15, 0.15),
            ]
        );
        assert_eq!(all[4..].len(), 3);
        assert_eq!(
            said(&first_changes(changes, 1)),
            [
                ("old".to_owned(), "gone", -50.0, -50.0),
                ("parseOrder".to_owned(), "same", 0.0, 45.0),
                ("new".to_owned(), "new", 4.85, 4.85),
            ]
        );
    }

    #[test]
    fn a_window_of_few_samples_is_not_compared() {
        let of = |value, samples| WindowTotals {
            value,
            samples,
            truncated: false,
        };
        for (before, after, is_comparable) in [
            (of(10, 50), of(10, 50), true),
            (of(10, 49), of(10, 5_000), false),
            (of(10, 5_000), of(10, 49), false),
            (of(0, 50), of(10, 50), false),
            (of(10, 50), of(0, 50), false),
        ] {
            assert_eq!(
                are_comparable(&before, &after),
                is_comparable,
                "{before:?} {after:?}"
            );
        }
    }
}
