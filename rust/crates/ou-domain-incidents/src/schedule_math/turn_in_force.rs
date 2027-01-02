//! Which turn of a layer with restriction times holds a moment, and whose it is.
//!
//! A turn that the restriction times leave no hour of is passed to nobody (#2413), so whose turn it
//! is depends on every turn before it. An hourly rotation of ten years has 87,600 of those, and
//! Node, which looked at each, had to remember where it had got to (`RotationMemory`, #13532).
//! Here they are counted instead: for as long as the clocks do not change, every week has the same
//! hours, and turns of one length begin at the same times of the week over and over. Only the turns
//! that a clock change touches are looked at one by one.

use super::*;
use std::collections::HashMap;

/// After how many turns of one length the next begins at the same time of the week as the first: at
/// most the hours of a week, as each turn lasts whole hours.
const TURNS_IN_A_ROUND: i64 = 7 * 24;

/// The turn of a layer that holds a moment.
pub(super) struct TurnInForce {
    /// When it begins. The layer's first can begin before the layer does.
    pub(super) start: DateTime<Utc>,
    /// When it is handed off.
    pub(super) end: DateTime<Utc>,
    /// At `end`.
    pub(super) cursor: RotationCursor,
    /// How many of the turns before it were passed to the next person.
    pub(super) passed_on: usize,
}

impl TurnInForce {
    /// The turn at `at`, which is no earlier than the layer's start; `None` when more than `cap`
    /// turns came before it.
    pub(super) fn find(
        config: &LayerConfig,
        hours: &mut OnCallHours<'_>,
        at: DateTime<Utc>,
        cap: usize,
    ) -> Option<Self> {
        let layer_start = config.start_date_time_of_layer;
        let (mut start, mut end, mut cursor) = turn_cursor_at(config, hours.tz, layer_start);
        let length = config.rotation.length();
        let (mut turns, mut passed_on) = (0, 0);
        while end <= at {
            turns += 1;
            passed_on += usize::from(hours.are_in(start.max(layer_start), end));
            start = end;
            let steady = length.map_or(0, |length| hours.steady_turns(start, length, at));
            if let Some(length) = length.filter(|_| steady > 0) {
                turns += steady as usize;
                passed_on += hours.turns_with_any(start, length, steady);
                start = cursor.skip(steady);
            }
            if turns > cap {
                return None;
            }
            end = cursor.step_by(1);
        }
        Some(Self {
            start,
            end,
            cursor,
            passed_on,
        })
    }
}

/// How a zone's clock goes at a moment.
enum Clock {
    /// As it does all week, until then.
    Steady(DateTime<Utc>),
    /// It was changed `at` a moment, `by` so much, no longer ago than that: times of the day that it
    /// skipped or has twice are read into these hours, or out of them.
    Changed { at: DateTime<Utc>, by: Duration },
}

impl Clock {
    fn at(tz: Tz, moment: DateTime<Utc>) -> Self {
        let second = Duration::seconds(1);
        let changed = moment
            .checked_add_signed(second)
            .and_then(|next| tz.change_before(next));
        if let Some(at) = changed {
            let by = Duration::seconds(ahead_of_utc(tz, at) - ahead_of_utc(tz, at - second));
            if moment - at < by.abs() {
                return Self::Changed { at, by };
            }
        }
        Self::Steady(tz.change_after(moment).unwrap_or(DateTime::<Utc>::MAX_UTC))
    }
}

/// How many seconds the clock of `tz` is ahead of UTC at `at`.
fn ahead_of_utc(tz: Tz, at: DateTime<Utc>) -> i64 {
    i64::from(
        tz.offset_from_utc_datetime(&at.naive_utc())
            .fix()
            .local_minus_utc(),
    )
}

/// When in the week the clock was changed, in UTC, and by how much.
type KindOfChange = (DateTime<Utc>, Duration);

/// Hours on call, each from and until so long after a change of the clock.
type HoursSinceChange = Vec<(Duration, Duration)>;

/// The hours that a layer's restriction times have it on call, as its turns have them.
pub(super) struct OnCallHours<'a> {
    restrictions: &'a RestrictionTimes,
    tz: Tz,
    /// Those of a week whose clock is not changed: the first of 1970, in UTC.
    of_a_week: Vec<UtcInterval>,
    /// Those of the time after a change of the clock, by the kind of change.
    after_changes: HashMap<KindOfChange, HoursSinceChange>,
}

const WEEK: Duration = Duration::weeks(1);

impl<'a> OnCallHours<'a> {
    pub(super) fn new(restrictions: &'a RestrictionTimes, tz: Tz) -> Self {
        let week = (DateTime::UNIX_EPOCH, DateTime::UNIX_EPOCH + WEEK);
        Self {
            restrictions,
            tz,
            of_a_week: trim_turn(week.0, week.1, restrictions, Tz::UTC),
            after_changes: HashMap::new(),
        }
    }

    /// Whether the turn `[start, end)` has any of them, and so is passed to the next person.
    pub(super) fn are_in(&mut self, start: DateTime<Utc>, end: DateTime<Utc>) -> bool {
        let mut from = start;
        // A turn of centuries is not looked through for hours that no week has.
        while from < end && !self.of_a_week.is_empty() {
            let (are_any, until) = match Clock::at(self.tz, from) {
                Clock::Steady(until) => {
                    let until = until.min(end);
                    (
                        self.are_in_week(self.in_the_week(from), until - from),
                        until,
                    )
                }
                Clock::Changed { at, by } => {
                    let until = (at + by.abs()).min(end);
                    (self.are_after_change(at, by, from, until), until)
                }
            };
            if are_any {
                return true;
            }
            from = until;
        }
        false
    }

    /// `at` as its clock reads, in the week of [`Self::of_a_week`].
    fn in_the_week(&self, at: DateTime<Utc>) -> DateTime<Utc> {
        let seconds = (at.timestamp() + ahead_of_utc(self.tz, at)).rem_euclid(WEEK.num_seconds());
        DateTime::from_timestamp(seconds, at.timestamp_subsec_nanos()).unwrap_or_default()
    }

    /// Whether the time of `length` from `at` in the week has any, while the clock is steady.
    fn are_in_week(&self, at: DateTime<Utc>, length: Duration) -> bool {
        // What is past the week's end is the next week's beginning.
        [at, at - WEEK].into_iter().any(|from| {
            let next = self.of_a_week.partition_point(|(_, end)| *end <= from);
            let begins = self.of_a_week.get(next).map(|(start, _)| *start);
            begins.is_some_and(|begins| begins < from + length.min(WEEK))
        })
    }

    /// Whether `[from, until)` has any, in the time that the change `by` so much is felt.
    fn are_after_change(
        &mut self,
        changed_at: DateTime<Utc>,
        by: Duration,
        from: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> bool {
        let kind = (self.in_the_week(changed_at), by);
        let hours = self.after_changes.entry(kind).or_insert_with(|| {
            let hours = trim_turn(
                changed_at,
                changed_at + by.abs(),
                self.restrictions,
                self.tz,
            );
            let since = |(start, end)| (start - changed_at, end - changed_at);
            hours.into_iter().map(since).collect()
        });
        let (from, until) = (from - changed_at, until - changed_at);
        hours
            .iter()
            .any(|(start, end)| *start < until && *end > from)
    }

    /// How many turns of `length`, the first from `start` on, are over by `at` and before the clock
    /// is next changed.
    fn steady_turns(&self, start: DateTime<Utc>, length: Duration, at: DateTime<Utc>) -> i64 {
        let Clock::Steady(until) = Clock::at(self.tz, start) else {
            return 0;
        };
        // One that is handed off as the clock is changed may be handed off an hour later.
        let until = at.min(until - Duration::seconds(1));
        ((until - start).num_seconds() / length.num_seconds()).max(0)
    }

    /// Of so many turns, one after another from `start` on while the clock is steady, how many
    /// have any.
    fn turns_with_any(&self, start: DateTime<Utc>, length: Duration, turns: i64) -> usize {
        let first = self.in_the_week(start);
        let week = WEEK.num_seconds();
        let each = length.num_seconds() % week;
        (0..turns.min(TURNS_IN_A_ROUND))
            .filter(|turn| {
                let seconds = (first.timestamp() + turn * each) % week;
                let at = DateTime::from_timestamp(seconds, first.timestamp_subsec_nanos());
                at.is_some_and(|at| self.are_in_week(at, length))
            })
            // It, and those that begin at the same time of a later week.
            .map(|turn| ((turns - 1 - turn) / TURNS_IN_A_ROUND + 1) as usize)
            .sum()
    }
}
