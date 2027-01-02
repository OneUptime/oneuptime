use super::turn_in_force::{OnCallHours, TurnInForce};
use super::*;
#[cfg(any(test, feature = "testing"))]
use std::collections::HashSet;

/// Layer expansion and priority-merging utilities (`LayerUtil`).
#[derive(Debug, Clone, Copy)]
pub struct LayerUtil;

impl LayerUtil {
    /// Expands a single layer over `[window_start, window_end)`, recording
    /// `rotation_turn_index` and un-clamped `rotation_period_starts_at_ms`, and says whether a
    /// cap was reached.
    ///
    /// - For `RestrictionType::None`, uses the **O(1)** analytical turn formula.
    /// - For `Daily`/`Weekly`, counts the turns from `start_date_time_of_layer` on that were passed
    ///   on ([`TurnInForce`]). Fully-restricted periods do NOT advance `current_user_index`,
    ///   whereas holidays cut afterwards DO advance it.
    /// - On pre-window cap exhaustion, returns `([], truncated: true)` (never emits wrong user).
    ///
    /// Turns meet at the hand-off: one ends at it, the next starts at it. Node's listing
    /// starts every turn after the first a second after the hand-off (Layer.ts) and stamps
    /// it with that second, but its own lookups of who is on call never see that second as
    /// a gap - a lookup's window starts at the moment asked about, where the turn in force
    /// starts at once - so here the turns meet, and a timeline agrees with the lookups.
    /// `rotation_period_starts_at_ms` is the turn's own start (the layer's start for its
    /// first turn), where Node stamps a turn a second after its hand-off and the first turn
    /// of a layer with no restriction with the start of the listing.
    pub fn get_layer_events_with_meta(
        layer: &LayerInput,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        caps: SimulationCaps,
    ) -> (Vec<ScheduleEvent>, bool) {
        if layer.users.is_empty() || window_end <= window_start {
            return (Vec::new(), false);
        }
        let effective_start = window_start.max(layer.config.start_date_time_of_layer);
        if effective_start >= window_end {
            return (Vec::new(), false);
        }

        let tz = parse_timezone(layer.config.timezone.as_deref());
        let user_count = layer.users.len();
        let holidays = holiday_periods(&layer.holidays, tz);
        let mut events = Vec::new();
        let mut iterations = 0_usize;

        // Fast path: RestrictionType::None -> O(1) analytical turn index.
        if layer.config.restriction_times.restriction_type == RestrictionType::None {
            let elapsed = count_elapsed_rotation_periods(
                layer.config.hand_off_time,
                layer.config.rotation,
                tz,
                layer.config.start_date_time_of_layer,
                effective_start,
            );
            let mut turn_idx = elapsed.rem_euclid(user_count as i64) as usize;
            let (mut period_start, mut period_end, mut cursor) =
                turn_cursor_at(&layer.config, tz, effective_start);

            while period_start < window_end {
                if iterations >= caps.in_window_cap {
                    return (events, true);
                }
                iterations += 1;

                let seg_s = period_start.max(effective_start);
                let seg_e = period_end.min(window_end);
                let slices = subtract_periods(vec![(seg_s, seg_e)], &holidays);
                events.extend(turn_events(layer, turn_idx, period_start, slices));

                turn_idx = (turn_idx + 1) % user_count;
                period_start = period_end;
                period_end = cursor.step_by(1);
                if period_end <= period_start {
                    break;
                }
            }
            return (events, false);
        }

        // Restricted path (Daily / Weekly): whose turn it is depends on the turns before.
        let restrictions = &layer.config.restriction_times;
        let mut hours = OnCallHours::new(restrictions, tz);
        let Some(turn) = TurnInForce::find(
            &layer.config,
            &mut hours,
            effective_start,
            caps.pre_window_cap,
        ) else {
            // Never emit wrong user when pre-window cap exhausts.
            return (Vec::new(), true);
        };
        let (mut period_start, mut period_end, mut cursor) = (turn.start, turn.end, turn.cursor);
        let mut turn_idx = turn.passed_on % user_count;
        // Of windows of the week there can be many: they are cut out of the window once, and not
        // for each turn.
        let hours_of_weeks = (restrictions.restriction_type == RestrictionType::Weekly)
            .then(|| trim_turn(effective_start, window_end, restrictions, tz));
        let since = effective_start
            .checked_sub_signed(Duration::days(3))
            .unwrap_or(effective_start);

        while period_start < window_end {
            if iterations >= caps.in_window_cap {
                return (events, true);
            }
            iterations += 1;

            let turn_start = period_start.max(layer.config.start_date_time_of_layer);
            let hours_of_turn = match &hours_of_weeks {
                Some(hours) => {
                    let first = hours.partition_point(|(_, end)| *end <= turn_start);
                    let of_turn = hours[first..].iter();
                    of_turn
                        .take_while(|(start, _)| *start < period_end)
                        .copied()
                        .collect()
                }
                // No further than the window: a turn can have begun centuries ago, and end with the
                // last moment a date can hold.
                None => trim_turn(
                    turn_start.max(since),
                    period_end.min(window_end),
                    restrictions,
                    tz,
                ),
            };
            let (from, until) = (turn_start.max(effective_start), period_end.min(window_end));
            let slices: Vec<UtcInterval> = hours_of_turn
                .into_iter()
                .map(|(start, end)| (start.max(from), end.min(until)))
                .filter(|(start, end)| end > start)
                .collect();
            // The hours it had before the window are the turn's as well.
            let has_active_time = !slices.is_empty()
                || turn_start < effective_start && hours.are_in(turn_start, period_end);
            let slices = subtract_periods(slices, &holidays);
            events.extend(turn_events(layer, turn_idx, period_start, slices));

            if has_active_time {
                turn_idx = (turn_idx + 1) % user_count;
            }
            period_start = period_end;
            period_end = cursor.step_by(1);
        }

        (events, false)
    }

    /// Priority-merges events from multiple layers (`removeOverlappingEvents`).
    ///
    /// Ascending `priority` wins (e.g., priority 1 carves priority 2 with a 1-second seam).
    /// Active-set pruning keeps complexity near-linear instead of $O(n^2)$.
    pub fn merge_layer_events(layers_events: Vec<Vec<ScheduleEvent>>) -> Vec<ScheduleEvent> {
        let mut by_priority: BTreeMap<i32, Vec<ScheduleEvent>> = BTreeMap::new();
        for evs in layers_events {
            for ev in evs {
                if ev.ends_at > ev.starts_at {
                    by_priority.entry(ev.priority).or_default().push(ev);
                }
            }
        }

        // Higher-priority claimed intervals (sorted & merged).
        let mut claimed: Vec<(DateTime<Utc>, DateTime<Utc>)> = Vec::new();
        let mut merged_events: Vec<ScheduleEvent> = Vec::new();

        for (_priority, mut evs) in by_priority {
            evs.sort_by(|a, b| {
                a.starts_at
                    .cmp(&b.starts_at)
                    .then(a.ends_at.cmp(&b.ends_at))
            });
            let mut layer_claimed: Vec<(DateTime<Utc>, DateTime<Utc>)> = Vec::new();
            let mut claimed_idx: usize = 0;

            for ev in evs {
                // Advance active-set pointer past claimed intervals ending at/before ev.starts_at.
                while claimed_idx < claimed.len() && claimed[claimed_idx].1 <= ev.starts_at {
                    claimed_idx += 1;
                }

                let mut current_start = ev.starts_at;
                let event_end = ev.ends_at;
                let mut scan = claimed_idx;

                while scan < claimed.len() && current_start < event_end {
                    let (cs, ce) = claimed[scan];
                    if cs >= event_end {
                        break;
                    }
                    if cs > current_start {
                        // Emit segment before higher-priority carve, with 1-second seam.
                        let seg_end = (cs - Duration::seconds(1)).min(event_end);
                        if seg_end > current_start {
                            let mut piece = ev.clone();
                            piece.starts_at = current_start;
                            piece.ends_at = seg_end;
                            merged_events.push(piece);
                            layer_claimed.push((current_start, seg_end));
                        }
                    }
                    // Resume 1 second after higher-priority interval ends.
                    current_start = current_start.max(ce + Duration::seconds(1));
                    scan += 1;
                }

                if current_start < event_end {
                    let mut piece = ev.clone();
                    piece.starts_at = current_start;
                    piece.ends_at = event_end;
                    merged_events.push(piece);
                    layer_claimed.push((current_start, event_end));
                }
            }

            claimed.extend(layer_claimed);
            claimed = merge_intervals(claimed);
        }

        merged_events.sort_by(|a, b| {
            a.starts_at
                .cmp(&b.starts_at)
                .then(a.priority.cmp(&b.priority))
                .then(a.ends_at.cmp(&b.ends_at))
        });
        merged_events
    }
}

/// The slices of a turn of `layer` that begins at `period_start`, whose turn is `turn_idx`.
fn turn_events(
    layer: &LayerInput,
    turn_idx: usize,
    period_start: DateTime<Utc>,
    slices: Vec<UtcInterval>,
) -> impl Iterator<Item = ScheduleEvent> + '_ {
    slices
        .into_iter()
        .filter(|(starts_at, ends_at)| ends_at > starts_at)
        .map(move |(starts_at, ends_at)| ScheduleEvent {
            user_id: layer.users[turn_idx].clone(),
            starts_at,
            ends_at,
            priority: layer.priority,
            layer_id: layer.layer_id.clone(),
            rotation_turn_index: turn_idx,
            rotation_period_starts_at_ms: period_start.timestamp_millis(),
            override_meta: None,
        })
}

/// User override application utilities (`UserOverrideUtil`).
#[derive(Debug, Clone, Copy)]
pub struct UserOverrideUtil;

impl UserOverrideUtil {
    /// The overrides that count in `context` - with somebody away, for a stretch of
    /// time - in the order Node weighs them: by `UserOverrideRecord::precedence`, then in
    /// the order given (`getApplicableOverrides`, which puts a schedule's own first and a
    /// policy's own next, and `buildAwayIndex`, which takes skips by precedence). The first
    /// to claim a stretch of a person's turn keeps it, as `applyOverridesToEvents` applies
    /// them one by one.
    pub(super) fn applicable_overrides(
        overrides: &[UserOverrideRecord],
        context: OverrideContext<'_>,
    ) -> Vec<UserOverrideRecord> {
        let mut applicable: Vec<UserOverrideRecord> = overrides
            .iter()
            .filter(|ov| {
                !ov.override_user_id.is_empty()
                    && ov.ends_at > ov.starts_at
                    && ov.applies_in(context)
            })
            .cloned()
            .collect();
        applicable.sort_by_key(UserOverrideRecord::precedence);
        applicable
    }

    /// Whether `ov` is an override of `person` that counts in `context` at `now`: from its start
    /// until its end.
    pub(crate) fn is_in_force(
        ov: &UserOverrideRecord,
        context: OverrideContext<'_>,
        person: &str,
        now: DateTime<Utc>,
    ) -> bool {
        ov.override_user_id.eq_ignore_ascii_case(person)
            && ov.starts_at <= now
            && now < ov.ends_at
            && ov.applies_in(context)
    }

    /// The override of `person` in force at `now` that decides for a page in `context`
    /// (`getAwayOverrides`): the narrowest, and of two as narrow the one that began first. Where
    /// that one's cover is no member of the project, the first that names somebody who is, when
    /// one does: nobody is left to a cover whom nothing pages (#22214).
    pub(crate) fn in_force<'a>(
        overrides: &'a [UserOverrideRecord],
        context: OverrideContext<'_>,
        person: &str,
        now: DateTime<Utc>,
    ) -> Option<&'a UserOverrideRecord> {
        let theirs = || {
            overrides
                .iter()
                .filter(|ov| Self::is_in_force(ov, context, person, now))
        };
        let rank = |ov: &&UserOverrideRecord| (ov.precedence(), ov.starts_at);
        let first = theirs().min_by_key(rank)?;
        if !first.cover_is_no_member {
            return Some(first);
        }
        let can_be_paged = |ov: &&UserOverrideRecord| !ov.is_skip() && !ov.cover_is_no_member;
        theirs()
            .filter(can_be_paged)
            .min_by_key(rank)
            .or(Some(first))
    }

    /// The stretches each skip in `applicable` has a person's turn handed on, in the order
    /// Node weighs them: a skip less the stretches an override of higher precedence for the
    /// same person names a cover for (`buildAwayIndex`).
    pub(super) fn effective_skips(
        applicable: &[UserOverrideRecord],
    ) -> Vec<(UtcInterval, &UserOverrideRecord)> {
        let mut skips = Vec::new();
        for skip in applicable.iter().filter(|ov| ov.is_skip()) {
            let mut remaining = vec![(skip.starts_at, skip.ends_at)];
            for cover in applicable.iter().filter(|ov| {
                !ov.is_skip()
                    && ov.precedence() < skip.precedence()
                    && ov
                        .override_user_id
                        .eq_ignore_ascii_case(&skip.override_user_id)
            }) {
                remaining = remaining
                    .into_iter()
                    .flat_map(|(s, e)| {
                        [(s, e.min(cover.starts_at)), (s.max(cover.ends_at), e)]
                            .into_iter()
                            .filter(|(piece_s, piece_e)| piece_e > piece_s)
                    })
                    .collect();
            }
            skips.extend(remaining.into_iter().map(|range| (range, skip)));
        }
        skips
    }

    /// Who has a turn handed on, `[start, end)`: the first after `turn_index` in the
    /// layer's turn order, wrapping round, who is away at no moment of it - with a cover
    /// or skipped - and is none of `exclude` (`getNextAvailable`).
    pub(super) fn next_available(
        layer_users: &[String],
        turn_index: usize,
        (start, end): UtcInterval,
        applicable: &[UserOverrideRecord],
        exclude: &[&str],
    ) -> Option<String> {
        let n = layer_users.len();
        (1..n)
            .map(|step| &layer_users[(turn_index + step) % n])
            .find(|candidate| {
                !exclude
                    .iter()
                    .any(|user| user.eq_ignore_ascii_case(candidate))
                    && !applicable.iter().any(|ov| {
                        ov.override_user_id.eq_ignore_ascii_case(candidate)
                            && ov.starts_at < end
                            && ov.ends_at > start
                    })
            })
            .cloned()
    }

    /// One turn through the skip pass (`skipEvent`): itself, or - while its person is
    /// skipped - the stretches it splits into where the skip, or somebody else in the
    /// layer's time away, starts or ends, joined again where they touch and say the same
    /// (`joinTouchingPieces`): the same person, for the same skip.
    pub(super) fn skip_event(
        event: ScheduleEvent,
        layer_users: &[String],
        applicable: &[UserOverrideRecord],
        skips: &[(UtcInterval, &UserOverrideRecord)],
    ) -> Vec<ScheduleEvent> {
        let mine: Vec<(UtcInterval, &UserOverrideRecord)> = skips
            .iter()
            .filter(|((s, e), skip)| {
                skip.override_user_id.eq_ignore_ascii_case(&event.user_id)
                    && *s < event.ends_at
                    && *e > event.starts_at
            })
            .copied()
            .collect();
        if mine.is_empty() {
            return vec![event];
        }

        let mut cuts = vec![event.starts_at, event.ends_at];
        let layer_away = applicable.iter().filter(|ov| {
            layer_users
                .iter()
                .any(|user| user.eq_ignore_ascii_case(&ov.override_user_id))
        });
        let ranges = mine
            .iter()
            .map(|(range, _)| *range)
            .chain(layer_away.map(|ov| (ov.starts_at, ov.ends_at)));
        for (s, e) in ranges {
            cuts.extend(
                [s, e]
                    .into_iter()
                    .filter(|at| event.starts_at < *at && *at < event.ends_at),
            );
        }
        cuts.sort();
        cuts.dedup();

        let mut pieces: Vec<(ScheduleEvent, Option<&UserOverrideRecord>)> = Vec::new();
        for pair in cuts.windows(2) {
            let (s, e) = (pair[0], pair[1]);
            let mut piece = event.clone();
            piece.starts_at = s;
            piece.ends_at = e;
            let skip = mine
                .iter()
                .find(|((skip_s, skip_e), _)| *skip_s < e && *skip_e > s)
                .map(|(_, skip)| *skip);
            if let Some(skip) = skip {
                let Some(taker) = Self::next_available(
                    layer_users,
                    event.rotation_turn_index,
                    (s, e),
                    applicable,
                    &[],
                ) else {
                    // Nobody left in the layer: it has nobody on call for this stretch.
                    continue;
                };
                piece.user_id = taker;
                piece.override_meta = Some(OverrideMeta {
                    original_user_id: event.user_id.clone(),
                    is_skip: true,
                    precedence: skip.precedence(),
                    override_starts_at: Some(skip.starts_at),
                    override_ends_at: Some(skip.ends_at),
                    on_call_duty_policy_id: skip.policy_id().map(str::to_string),
                    on_call_duty_policy_schedule_id: skip.schedule_id().map(str::to_string),
                });
            }
            let same_as_last = pieces.last_mut().filter(|(last, last_skip)| {
                last.ends_at == s
                    && last.user_id == piece.user_id
                    && last_skip.map(skip_identity) == skip.map(skip_identity)
            });
            match same_as_last {
                Some((last, _)) => last.ends_at = e,
                None => pieces.push((piece, skip)),
            }
        }
        pieces.into_iter().map(|(piece, _)| piece).collect()
    }

    /// Step 2 of 4: Applies skip overrides *per layer before merge*.
    ///
    /// A skip override (`route_alerts_to_user_id == None`) hands the skipped stretch of a
    /// turn to the next user in `layer_users` after `event.rotation_turn_index` who is NOT
    /// away (neither covered nor skipped) then. If everyone in the layer is away, the
    /// stretch is dropped so lower-priority layers can cover it. The base rotation index
    /// never shifts. Only the skipped person's turns are split, as Node's
    /// `applySkipsToLayerEvents` splits them.
    pub fn apply_skips_to_layer_events(
        events: Vec<ScheduleEvent>,
        layer_users: &[String],
        overrides: &[UserOverrideRecord],
        context: OverrideContext<'_>,
    ) -> Vec<ScheduleEvent> {
        let applicable = Self::applicable_overrides(overrides, context);
        let skips = Self::effective_skips(&applicable);
        events
            .into_iter()
            .flat_map(|event| Self::skip_event(event, layer_users, &applicable, &skips))
            .collect()
    }

    /// Step 4 of 4: Applies named cover overrides *after* priority merge, as Node's
    /// `applyOverridesToEvents` does: each cover in turn, in the order
    /// [`Self::applicable_overrides`] gives them, cuts the turns of the person it covers
    /// (`splitEventByOverride`). The first cover to claim a stretch of a person's turn keeps
    /// it, and a stretch an override already changed - a turn handed on by a skip, or taken
    /// by an earlier cover - is left whole (overrides are not transitive).
    ///
    /// A cover who is no member of the project takes no turn: nothing pages them, so its person
    /// keeps it, and is paged (#22214).
    pub fn apply_overrides_to_events(
        events: Vec<ScheduleEvent>,
        overrides: &[UserOverrideRecord],
        context: OverrideContext<'_>,
    ) -> Vec<ScheduleEvent> {
        let applicable = Self::applicable_overrides(overrides, context);
        // A skip names nobody to hand a turn to (`isSkip`): it was applied before the merge.
        let covers = applicable
            .iter()
            .filter(|ov| !ov.cover_is_no_member)
            .filter_map(|ov| {
                ov.route_alerts_to_user_id
                    .as_deref()
                    .filter(|cover_user| !cover_user.is_empty())
                    .map(|cover_user| (ov, cover_user))
            });
        let mut working = events;
        for (ov, cover_user) in covers {
            working = working
                .into_iter()
                .flat_map(|event| Self::split_event_by_override(event, ov, cover_user))
                .collect();
        }
        working
    }

    /// One turn cut by one cover, as Node's `splitEventByOverride` cuts it: a turn of
    /// somebody else, or one an override already changed, is left whole; otherwise the
    /// stretch the cover overlaps goes to `cover_user`, and the turn's person keeps what is
    /// before and after it. The bounds are compared by the second, as `OneUptimeDate`'s
    /// `isAfter`, `isBefore`, `isOnOrAfter` and `isOnOrBefore` compare them, so a cover
    /// within the second a turn starts takes the turn from its start, and one that ends
    /// within that second does not reach it.
    pub(super) fn split_event_by_override(
        event: ScheduleEvent,
        ov: &UserOverrideRecord,
        cover_user: &str,
    ) -> Vec<ScheduleEvent> {
        let second = |at: DateTime<Utc>| at.timestamp();
        if event.override_meta.is_some()
            || !event.user_id.eq_ignore_ascii_case(&ov.override_user_id)
            || second(ov.starts_at) >= second(event.ends_at)
            || second(ov.ends_at) <= second(event.starts_at)
        {
            return vec![event];
        }
        let cover_start = if second(ov.starts_at) > second(event.starts_at) {
            ov.starts_at
        } else {
            event.starts_at
        };
        let cover_end = if second(ov.ends_at) < second(event.ends_at) {
            ov.ends_at
        } else {
            event.ends_at
        };
        let mut pieces = Vec::with_capacity(3);
        if second(event.starts_at) < second(cover_start) {
            pieces.push(ScheduleEvent {
                ends_at: cover_start,
                ..event.clone()
            });
        }
        pieces.push(ScheduleEvent {
            user_id: cover_user.to_string(),
            starts_at: cover_start,
            ends_at: cover_end,
            override_meta: Some(OverrideMeta {
                original_user_id: event.user_id.clone(),
                is_skip: false,
                precedence: ov.precedence(),
                override_starts_at: Some(ov.starts_at),
                override_ends_at: Some(ov.ends_at),
                on_call_duty_policy_id: ov.policy_id().map(str::to_string),
                on_call_duty_policy_schedule_id: ov.schedule_id().map(str::to_string),
            }),
            ..event.clone()
        });
        if second(event.ends_at) > second(cover_end) {
            pieces.push(ScheduleEvent {
                starts_at: cover_end,
                ..event
            });
        }
        pieces
    }
}

/// What makes two stretches handed on the same skip, as Node's `getSkipIdentity` tells
/// them apart: whose skip, from when to when, for which schedule or policy.
pub(super) fn skip_identity(
    skip: &UserOverrideRecord,
) -> (
    &str,
    DateTime<Utc>,
    DateTime<Utc>,
    Option<&str>,
    Option<&str>,
) {
    (
        skip.override_user_id.as_str(),
        skip.starts_at,
        skip.ends_at,
        skip.schedule_id(),
        skip.policy_id(),
    )
}

/// Complete computed roster snapshot for an on-call schedule at a point in time
/// (`OnCallDutyPolicyScheduleService.refreshCurrentUserIdAndHandoffTimeInSchedule`, #14417).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRosterSnapshot {
    /// Currently on-call user ID at `now` (if any).
    pub current_user_id: Option<String>,
    /// Next on-call user ID after the current shift (or next upcoming shift if off-hours/gap).
    pub next_user_id: Option<String>,
    /// Start timestamp of the current shift (if any).
    pub roster_start_at: Option<DateTime<Utc>>,
    /// End / handoff timestamp of the current shift (if any).
    pub roster_handoff_at: Option<DateTime<Utc>>,
    /// Start timestamp of the next upcoming shift (if any).
    pub roster_next_start_at: Option<DateTime<Utc>>,
    /// End / handoff timestamp of the next upcoming shift (if any).
    pub roster_next_handoff_at: Option<DateTime<Utc>>,
    /// The rotation turn of the shift on call now ([`TimelineShift::turn_key`]), if anyone is.
    /// The roster stores the turn it is in through the hours between a turn's windows
    /// ([`roster_turn_key`]), which a refresh works out from this and the turn it stored.
    pub roster_turn_key: Option<String>,
    /// Nobody is on call now, and nobody is meant to be until then ([`off_hours_until`]).
    pub roster_off_hours_until: Option<DateTime<Utc>>,
    /// The rotation turn of the next shift, if there is one.
    pub next_turn_key: Option<String>,
    /// When the turn of the shift on call now ends, when more windows of it follow that
    /// shift ([`RosterShift::turn_ends_at`]).
    pub current_turn_ends_at: Option<DateTime<Utc>>,
    /// When the turn of the next shift ends, when more windows of it follow that shift.
    pub next_turn_ends_at: Option<DateTime<Utc>>,
}

/// One shift of a schedule's roster, as Node's `ScheduleRoster.RosterShift` states it: who,
/// since and until when, the rotation turn it is part of, and when that turn's last window
/// ends when more windows of it follow this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterShift {
    /// Who is on call in the shift.
    pub user_id: String,
    /// When the shift starts.
    pub start: DateTime<Utc>,
    /// When the shift ends: its hand-off.
    pub end: DateTime<Utc>,
    /// The rotation turn the shift is part of ([`TimelineShift::turn_key`]).
    pub turn_key: String,
    /// When the turn's last window ends, when more windows of it follow this shift with
    /// nobody else on call between them; `None` when this shift is the turn's last, or the
    /// windows run past what was resolved.
    pub turn_ends_at: Option<DateTime<Utc>>,
}

/// Who is on call now and next in a schedule (Node's `ScheduleRosterState`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RosterState {
    /// The shift on call at `now`, if anyone is.
    pub current: Option<RosterShift>,
    /// The next shift after it, or after `now` when nobody is on call.
    pub next: Option<RosterShift>,
}

/// The roster at `now`, from the shifts of a window that holds it (Node's
/// `ScheduleRoster.getRoster`): the shift on call at `now`, and the first after it that
/// starts at or after its end - or, with nobody on call, the first that starts after `now`.
/// A shift that reaches `window_end` may go on past it: the turn it is part of is not said
/// to end.
pub fn roster_state(
    shifts: &[TimelineShift],
    now: DateTime<Utc>,
    window_end: Option<DateTime<Utc>>,
) -> RosterState {
    let (current, next) = current_and_next(shifts, now);
    RosterState {
        current: current.map(|index| to_roster_shift(shifts, index, window_end)),
        next: next.map(|index| to_roster_shift(shifts, index, window_end)),
    }
}

/// Which of `shifts` is on call at `now`, and which is next ([`roster_state`]).
fn current_and_next(
    shifts: &[TimelineShift],
    now: DateTime<Utc>,
) -> (Option<usize>, Option<usize>) {
    let current_index = shifts
        .iter()
        .position(|shift| shift.start <= now && shift.end > now);
    let from = current_index
        .and_then(|index| shifts.get(index))
        .map_or(now, |shift| shift.end);
    let next_index = shifts
        .iter()
        .enumerate()
        .position(|(index, shift)| match current_index {
            Some(current) => index > current && shift.start >= from,
            None => shift.start > from,
        });
    (current_index, next_index)
}

/// The window that shows the whole of the two shifts a roster names at `now`, by the `shifts` found
/// in `[from, until)`: the turn or the cover of one that is on call from `from` on is followed back
/// to its beginning, and that of one which nothing follows before `until` to its end.
fn window_of_the_whole(
    layers: &[LayerInput],
    shifts: &[TimelineShift],
    (from, until): UtcInterval,
    now: DateTime<Utc>,
) -> UtcInterval {
    let at_most = Duration::days(ROSTER_DAYS_AT_MOST);
    let mut wider = (from, until);
    let (current, next) = current_and_next(shifts, now);
    for index in [current, next].into_iter().flatten() {
        let shift = &shifts[index];
        let (begins, ends) = longest_of(layers, shift);
        if shift.start <= from {
            wider.0 = wider.0.min(begins.max(now - at_most));
        }
        let is_last = shifts[index..]
            .iter()
            .all(|later| later.turn_key == shift.turn_key);
        if is_last && ends >= until {
            let ahead = ends.min(now + at_most) + Duration::days(ROSTER_DAYS_AHEAD);
            wider.1 = wider.1.max(ahead);
        }
    }
    wider
}

/// From when to when `shift` can last, wherever it was cut: the cover that puts its person there,
/// else the turn of the rotation it is part of.
fn longest_of(layers: &[LayerInput], shift: &TimelineShift) -> UtcInterval {
    if let Some(cover) = &shift.override_meta {
        return (
            cover.override_starts_at.unwrap_or(shift.start),
            cover.override_ends_at.unwrap_or(shift.end),
        );
    }
    let layer = layers
        .iter()
        .find(|layer| shift.layer_id.as_ref() == Some(&layer.layer_id));
    layer.map_or((shift.start, shift.end), |layer| {
        let tz = parse_timezone(layer.config.timezone.as_deref());
        // A moment within the turn: where a shift begins or ends can be a second beside it.
        let within = shift.start + (shift.end - shift.start) / 2;
        turn_period_at(&layer.config, tz, within)
    })
}

/// `shifts[index]` as the roster states it, with when its turn ends (Node's
/// `ScheduleRoster.toRosterShift`).
pub(super) fn to_roster_shift(
    shifts: &[TimelineShift],
    index: usize,
    window_end: Option<DateTime<Utc>>,
) -> RosterShift {
    let shift = &shifts[index];
    // The shifts after it of the same turn, with nobody else's between.
    let mut last = index;
    while shifts
        .get(last + 1)
        .is_some_and(|following| following.turn_key == shift.turn_key)
    {
        last += 1;
    }
    let turn_end = shifts[last].end;
    let runs_past_window = window_end.is_some_and(|end| turn_end >= end);
    RosterShift {
        user_id: shift.user_id.clone(),
        start: shift.start,
        end: shift.end,
        turn_key: shift.turn_key.clone(),
        turn_ends_at: (last > index && !runs_past_window).then_some(turn_end),
    }
}

/// Whether two turn keys name one turn: the same person's in the same layer, begun within a
/// second of each other. The Node.js server began every turn but a layer's first one second after
/// its hand-off, and the turn it kept still stands in a schedule's roster after the upgrade.
fn is_same_turn(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let read = |key: &str| {
        let (turn, begun_ms) = key.rsplit_once('|')?;
        Some((turn.to_owned(), begun_ms.parse::<i64>().ok()?))
    };
    match (read(a), read(b)) {
        (Some((a, a_begun)), Some((b, b_begun))) => a == b && a_begun.abs_diff(b_begun) <= 1_000,
        _ => false,
    }
}

/// The turn the roster is in, as it stores it (Node's `ScheduleRoster.getRosterTurnKey`):
/// somebody on call - the turn of their shift; nobody on call between two windows of the
/// turn it was in - the next shift is of that turn - still that turn; nobody on call
/// otherwise - none. A turn never stored is none: everyone is told as at any start of a turn.
pub fn roster_turn_key(
    previous_turn_key: Option<&str>,
    current_turn_key: Option<&str>,
    next_turn_key: Option<&str>,
) -> Option<String> {
    if let Some(current) = current_turn_key {
        return (!current.is_empty()).then(|| current.to_string());
    }
    match (previous_turn_key, next_turn_key) {
        (Some(previous), Some(next)) if !previous.is_empty() && is_same_turn(previous, next) => {
            Some(next.to_string())
        }
        _ => None,
    }
}

/// Whether the person on call now is resuming the turn they were on call for before a
/// window of its active hours closed (Node's `ScheduleRoster.isTurnResuming`): nobody was on
/// call since, and the turn kept between its windows is theirs. Then they are not told
/// "You are now on-call" again.
pub fn is_turn_resuming(
    previous_user_id: Option<&str>,
    previous_turn_key: Option<&str>,
    current_turn_key: Option<&str>,
) -> bool {
    previous_user_id.is_none_or(str::is_empty)
        && previous_turn_key
            .filter(|previous| !previous.is_empty())
            .zip(current_turn_key)
            .is_some_and(|(previous, current)| is_same_turn(previous, current))
}

/// Whether the person who was on call is only between two windows of their turn (Node's
/// `ScheduleRoster.isTurnPausing`): nobody is on call now, and the next shift is of the turn
/// theirs was. Then they are not told "You are no longer on-call".
pub fn is_turn_pausing(
    previous_user_id: Option<&str>,
    previous_turn_key: Option<&str>,
    current_turn_key: Option<&str>,
    next_turn_key: Option<&str>,
) -> bool {
    previous_user_id.is_some_and(|user| !user.is_empty())
        && current_turn_key.is_none()
        && previous_turn_key
            .filter(|previous| !previous.is_empty())
            .zip(next_turn_key)
            .is_some_and(|(previous, next)| is_same_turn(previous, next))
}

/// Who comes after whoever is on call in a schedule ([`ScheduleResolution::next_in_rotation`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextInRotation {
    /// Nobody is on call in it.
    NobodyOnCall,
    /// Somebody is on call, and their rotation has nobody else, or everybody else is away.
    Nobody,
    /// The next person.
    Person(String),
}

/// How many days before now whoever is on call and next is looked for at first.
const ROSTER_DAYS_BACK: i64 = 30;
/// And how many days after it.
const ROSTER_DAYS_AHEAD: i64 = 90;
/// How many days back and ahead a turn or a cover is followed: a century.
const ROSTER_DAYS_AT_MOST: i64 = 36_525;

/// Complete 4-step on-call schedule resolution pipeline (`ScheduleResolution`).
#[derive(Debug, Clone, Copy)]
pub struct ScheduleResolution;

/// Of the turns in the second from `at` on, the one a page at `at` goes to: the one `at` falls
/// in, else the first to begin, as Node takes it (`getCurrentOnCallInSchedule`). The merge ends a
/// turn a second before a higher layer takes over, and somebody is on call in that second too.
fn turn_at(turns: Vec<ScheduleEvent>, at: DateTime<Utc>) -> Option<ScheduleEvent> {
    turns
        .into_iter()
        .filter(|turn| turn.ends_at > at)
        .min_by_key(|turn| turn.starts_at.max(at))
}

impl ScheduleResolution {
    /// Computes the full roster snapshot (current user, next user, start/handoff timestamps,
    /// turn key, and off-hours resume time) over a lookahead window from `now` (`#14417`).
    pub fn roster_snapshot(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        context: OverrideContext<'_>,
        covers_only_active_hours: bool,
        now: DateTime<Utc>,
    ) -> ScheduleRosterSnapshot {
        let roster = Self::roster(layers, overrides, context, now);
        let current_shift = roster.current.as_ref();
        let next_shift = roster.next.as_ref();
        let roster_off_hours_until = if current_shift.is_none() {
            off_hours_until(covers_only_active_hours, layers, now)
        } else {
            None
        };
        ScheduleRosterSnapshot {
            current_user_id: current_shift.map(|s| s.user_id.clone()),
            next_user_id: next_shift.map(|s| s.user_id.clone()),
            roster_start_at: current_shift.map(|s| s.start),
            roster_handoff_at: current_shift.map(|s| s.end),
            roster_next_start_at: next_shift.map(|s| s.start),
            roster_next_handoff_at: next_shift.map(|s| s.end),
            roster_turn_key: current_shift.map(|s| s.turn_key.clone()),
            roster_off_hours_until,
            next_turn_key: next_shift.map(|s| s.turn_key.clone()),
            current_turn_ends_at: current_shift.and_then(|s| s.turn_ends_at),
            next_turn_ends_at: next_shift.and_then(|s| s.turn_ends_at),
        }
    }

    /// Who is on call at `now` and next, read from the shifts the timeline shows (Node's
    /// `ScheduleRoster.getRoster`), each with the rotation turn it is part of. They are looked for
    /// from [`ROSTER_DAYS_BACK`] to [`ROSTER_DAYS_AHEAD`], and then again over the whole of a turn
    /// or a cover that reaches beyond that: a rotation of months, a first turn of any length.
    fn roster(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        context: OverrideContext<'_>,
        now: DateTime<Utc>,
    ) -> RosterState {
        let mut window = (
            now - Duration::days(ROSTER_DAYS_BACK),
            now + Duration::days(ROSTER_DAYS_AHEAD),
        );
        let mut found_before = None;
        loop {
            let resolved = Self::resolve(
                layers,
                overrides,
                context,
                window.0,
                window.1,
                SimulationCaps::calendar_feed(),
            );
            // Some layer has more turns in that time than are gone through, which may be all before
            // `now`: what the shorter time showed stands.
            if resolved.truncated {
                if let Some(found) = found_before {
                    return found;
                }
            }
            let shifts = group_events_into_timeline_shifts(&resolved.events);
            let found = roster_state(&shifts, now, Some(window.1));
            let wider = window_of_the_whole(layers, &shifts, window, now);
            if wider == window {
                return found;
            }
            window = wider;
            found_before = Some(found);
        }
    }

    /// Resolves `layers` + `overrides` over `[window_start, window_end)`.
    pub fn resolve(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        context: OverrideContext<'_>,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        caps: SimulationCaps,
    ) -> ScheduleResolutionResult {
        let mut any_truncated = false;
        let mut per_layer_events = Vec::with_capacity(layers.len());

        // Step 1 & Step 2: Expand each layer + apply per-layer skip overrides before merge.
        for layer in layers {
            let (expanded, truncated) =
                LayerUtil::get_layer_events_with_meta(layer, window_start, window_end, caps);
            if truncated {
                any_truncated = true;
            }
            let after_skips = UserOverrideUtil::apply_skips_to_layer_events(
                expanded,
                &layer.users,
                overrides,
                context,
            );
            per_layer_events.push(after_skips);
        }

        // Step 3: Priority merge (lower priority number wins, 1s seam).
        let merged = LayerUtil::merge_layer_events(per_layer_events);

        // Step 4: Named cover overrides after merge.
        let final_events = UserOverrideUtil::apply_overrides_to_events(merged, overrides, context);

        ScheduleResolutionResult {
            events: final_events,
            truncated: any_truncated,
        }
    }

    /// Resolves the currently on-call user ID at exact timestamp `at` (if any).
    pub fn current_on_call_user(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        context: OverrideContext<'_>,
        at: DateTime<Utc>,
    ) -> Option<String> {
        Self::current_on_call(layers, overrides, context, at).map(|ev| ev.user_id)
    }

    /// The slice on call at exact timestamp `at` (if any): who is on call, and - where an
    /// override put them there - whom they stand in for (`getCurrentOnCallInSchedule`).
    pub fn current_on_call(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        context: OverrideContext<'_>,
        at: DateTime<Utc>,
    ) -> Option<ScheduleEvent> {
        let res = Self::resolve(
            layers,
            overrides,
            context,
            at,
            at + Duration::seconds(1),
            SimulationCaps::default(),
        );
        turn_at(res.events, at)
    }

    /// Resolves the "next in rotation" backup user at timestamp `at` for a schedule
    /// ([`Self::next_in_rotation`]). `None` when nobody is on call, or nobody else in the layer
    /// can be paged.
    pub fn next_in_rotation_user(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        context: OverrideContext<'_>,
        at: DateTime<Utc>,
    ) -> Option<String> {
        match Self::next_in_rotation(layers, overrides, context, at) {
            NextInRotation::Person(user_id) => Some(user_id),
            NextInRotation::NobodyOnCall | NextInRotation::Nobody => None,
        }
    }

    /// Who comes after whoever is on call at `at`, as Node's
    /// `ScheduleResolution.resolveNextInRotation` finds them: whoever is on call at `at`, from
    /// the layer that has them, then the first after that layer's turn in its turn order,
    /// wrapping round, who is away at no moment of `[at, at + 1s)` - with a cover or skipped -
    /// and is neither on call already nor the one whose turn it is
    /// (`UserOverrideUtil.getNextInRotation`).
    pub fn next_in_rotation(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        context: OverrideContext<'_>,
        at: DateTime<Utc>,
    ) -> NextInRotation {
        let Some(on_call) = Self::current_on_call(layers, overrides, context, at) else {
            return NextInRotation::NobodyOnCall;
        };
        // Of a turn that begins in a moment, whoever comes next as it begins.
        let at = on_call.starts_at.max(at);
        let moment = (at, at + Duration::seconds(1));
        layers
            .iter()
            .find(|layer| layer.layer_id == on_call.layer_id)
            .and_then(|layer| {
                // The turn in the rotation at the moment, before anybody was skipped or covered.
                let (turns, _) = LayerUtil::get_layer_events_with_meta(
                    layer,
                    moment.0,
                    moment.1,
                    SimulationCaps::default(),
                );
                let turn = turn_at(turns, at)?;
                let applicable = UserOverrideUtil::applicable_overrides(overrides, context);
                UserOverrideUtil::next_available(
                    &layer.users,
                    turn.rotation_turn_index,
                    moment,
                    &applicable,
                    &[&on_call.user_id, &turn.user_id],
                )
            })
            .map_or(NextInRotation::Nobody, NextInRotation::Person)
    }

    /// Collects distinct active user IDs across `[window_start, window_end)`.
    #[cfg(any(test, feature = "testing"))]
    pub fn distinct_users_in_window(
        layers: &[LayerInput],
        overrides: &[UserOverrideRecord],
        context: OverrideContext<'_>,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> HashSet<String> {
        Self::resolve(
            layers,
            overrides,
            context,
            window_start,
            window_end,
            SimulationCaps::default(),
        )
        .events
        .into_iter()
        .map(|ev| ev.user_id)
        .collect()
    }
}

/// One grouped and seam-normalized shift emitted for the schedule timeline
/// (`ScheduleShiftUtil.getTimelineShifts` + `ShiftSeamUtil.normalizeSeams`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineShift {
    /// Active on-call user UUID.
    pub user_id: String,
    /// Seam-normalized shift start (UTC).
    pub start: DateTime<Utc>,
    /// Seam-normalized exclusive shift end (UTC).
    pub end: DateTime<Utc>,
    /// Originating layer UUID (`None` if empty).
    pub layer_id: Option<String>,
    /// Override provenance inherited from the shift's segments, if any.
    pub override_meta: Option<OverrideMeta>,
    /// The rotation turn the shift is part of: its group key (the person, the override that
    /// put them there, the layer and the rotation period), as Node's
    /// `ScheduleShiftUtil.getTimelineShifts` keeps it as `turnKey`. Two shifts of one turn
    /// are one person's windows of active hours in it.
    pub turn_key: String,
}

/// Snaps a start timestamp on second `:01` down to the start of its minute
/// (`ShiftSeamUtil.snapStart`).
pub(super) fn snap_shift_start(at: DateTime<Utc>) -> DateTime<Utc> {
    if at.second() == 1 {
        let floored_ms = at.timestamp_millis().div_euclid(60_000) * 60_000;
        DateTime::from_timestamp_millis(floored_ms).unwrap_or(at)
    } else {
        at
    }
}

/// Snaps an end timestamp on second `:59` up to the start of the next minute
/// (`ShiftSeamUtil.snapEnd`).
pub(super) fn snap_shift_end(at: DateTime<Utc>) -> DateTime<Utc> {
    if at.second() == 59 {
        let ceiled_ms = (at.timestamp_millis().div_euclid(60_000) + 1) * 60_000;
        DateTime::from_timestamp_millis(ceiled_ms).unwrap_or(at)
    } else {
        at
    }
}

/// Group key matching `ScheduleShiftUtil.groupKeyByUserOverrideAndLayer`: keeps a shift inside
/// one user, one override window (ignoring rotation period so an override spanning a handoff
/// stays one shift), one layer, and (for non-override turns) one rotation period.
pub(super) fn timeline_shift_group_key(event: &ScheduleEvent) -> String {
    let user = event.user_id.to_lowercase();
    let layer = event.layer_id.to_lowercase();
    let (override_part, period_part) = match event.override_meta.as_ref() {
        Some(meta) => {
            let ov_start = meta.override_starts_at.unwrap_or(event.starts_at);
            let ov_end = meta.override_ends_at.unwrap_or(event.ends_at);
            (
                format!(
                    "{}@{}-{}",
                    meta.original_user_id.to_lowercase(),
                    ov_start.timestamp_millis(),
                    ov_end.timestamp_millis()
                ),
                String::new(),
            )
        }
        None => (
            String::new(),
            event.rotation_period_starts_at_ms.to_string(),
        ),
    };
    format!("{user}|{override_part}|{layer}|{period_part}")
}

/// Whether the turn that [`timeline_shift_group_key`] names is its person's own in the rotation:
/// no override put them there.
pub(crate) fn is_own_turn(turn_key: &str) -> bool {
    turn_key.split('|').nth(1).is_some_and(str::is_empty)
}

/// Normalizes 1-second engine seams on a list of [`TimelineShift`]s (`ShiftSeamUtil.normalizeSeams`):
/// 1. Shifts are sorted by `(start, end)`.
/// 2. Starts on second `:01` snap down to `:00`; ends on second `:59` snap up to the next minute.
///    Neither goes past the shift next to it: somebody may hand off on any second, and the roster
///    changes hands when the pages do.
/// 3. Adjacent shifts within `0..=1000ms` are made to touch (`shift.end = next.start`).
pub fn normalize_shift_seams(shifts: Vec<TimelineShift>) -> Vec<TimelineShift> {
    let mut normalized = shifts;
    normalized.sort_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));

    let mut ended_before: Option<DateTime<Utc>> = None;
    for idx in 0..normalized.len() {
        let starts_after = normalized.get(idx + 1).map(|next| next.start);
        let shift = &mut normalized[idx];
        let ended = ended_before.filter(|ended| *ended <= shift.start);
        let starts = starts_after.filter(|starts| *starts >= shift.end);
        ended_before = Some(shift.end);
        let snapped_start = snap_shift_start(shift.start);
        let snapped_start = ended.map_or(snapped_start, |ended| snapped_start.max(ended));
        let snapped_end = snap_shift_end(shift.end);
        let snapped_end = starts.map_or(snapped_end, |starts| snapped_end.min(starts));
        if shift.end > shift.start && snapped_end > snapped_start {
            shift.start = snapped_start;
            shift.end = snapped_end;
        }
    }

    for idx in 0..normalized.len().saturating_sub(1) {
        let next_start = normalized[idx + 1].start;
        let delta_ms = (next_start - normalized[idx].end).num_milliseconds();
        if (0..=SHIFT_SEAM_TOLERANCE_MS).contains(&delta_ms) {
            normalized[idx].end = next_start;
        }
    }

    normalized.retain(|shift| shift.end > shift.start);
    normalized
}

/// Collapses resolved [`ScheduleEvent`] segments into contiguous, seam-normalized
/// [`TimelineShift`]s (`ScheduleShiftUtil.getTimelineShifts`).
pub fn group_events_into_timeline_shifts(events: &[ScheduleEvent]) -> Vec<TimelineShift> {
    let mut sorted: Vec<&ScheduleEvent> = events
        .iter()
        .filter(|ev| !ev.user_id.is_empty() && ev.ends_at > ev.starts_at)
        .collect();
    sorted.sort_by_key(|a| a.starts_at);

    let mut grouped: Vec<TimelineShift> = Vec::new();
    let mut last_key: Option<String> = None;

    for ev in sorted {
        let key = timeline_shift_group_key(ev);
        let merged_with_last =
            if let (Some(last), Some(prev_key)) = (grouped.last_mut(), last_key.as_deref()) {
                let gap_ms = (ev.starts_at - last.end).num_milliseconds().abs();
                if prev_key == key
                    && gap_ms <= TIMELINE_CONTIGUITY_TOLERANCE_MS
                    && last.end <= ev.ends_at
                {
                    if ev.ends_at > last.end {
                        last.end = ev.ends_at;
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };

        if merged_with_last {
            continue;
        }

        grouped.push(TimelineShift {
            user_id: ev.user_id.clone(),
            start: ev.starts_at,
            end: ev.ends_at,
            layer_id: (!ev.layer_id.is_empty()).then(|| ev.layer_id.clone()),
            override_meta: ev.override_meta.clone(),
            turn_key: key.clone(),
        });
        last_key = Some(key);
    }

    normalize_shift_seams(grouped)
}

/// Active hours of a single layer over `[from, until)` (`LayerUtil.getActiveWindows`):
/// starting no earlier than `layer.config.start_date_time_of_layer`, trimmed to its
/// restriction times, and minus its holidays - regardless of whether anyone is assigned.
pub fn layer_active_windows(
    layer: &LayerInput,
    from: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Vec<UtcInterval> {
    let effective_from = from.max(layer.config.start_date_time_of_layer);
    if effective_from >= until {
        return Vec::new();
    }
    let tz = parse_timezone(layer.config.timezone.as_deref());
    let trimmed = merge_intervals(trim_turn(
        effective_from,
        until,
        &layer.config.restriction_times,
        tz,
    ));
    merge_intervals(subtract_holidays(trimmed, &layer.holidays, tz))
}

/// Joins intervals that overlap, touch, or are separated by at most `across_seconds`
/// (`ScheduleOnCallHours.join`).
pub fn join_intervals_across(
    mut intervals: Vec<UtcInterval>,
    across_seconds: i64,
) -> Vec<UtcInterval> {
    intervals.retain(|(s, e)| e > s);
    intervals.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let slack = Duration::seconds(across_seconds.max(0));
    let mut joined: Vec<UtcInterval> = Vec::with_capacity(intervals.len());
    for (s, e) in intervals {
        if let Some(last) = joined.last_mut() {
            let limit = last
                .1
                .checked_add_signed(slack)
                .unwrap_or(DateTime::<Utc>::MAX_UTC);
            if s <= limit {
                if e > last.1 {
                    last.1 = e;
                }
                continue;
            }
        }
        joined.push((s, e));
    }
    joined
}

/// The schedule's on-call hours over `[from, until)` (`ScheduleOnCallHours.getWindows`):
/// every layer's active windows joined across [`ON_CALL_HOURS_SETTLE_SECONDS`].
pub fn schedule_on_call_hours(
    layers: &[LayerInput],
    from: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Vec<UtcInterval> {
    if until <= from {
        return Vec::new();
    }
    let mut all = Vec::new();
    for layer in layers {
        all.extend(layer_active_windows(layer, from, until));
    }
    join_intervals_across(all, ON_CALL_HOURS_SETTLE_SECONDS)
}

/// The on-call hours that decide whether a schedule is in its off hours at `at`
/// ([`off_hours_among`]): from a minute before, so that hours that began seconds ago are seen to
/// begin, and as far ahead as they are looked for.
pub(crate) fn on_call_hours_around(layers: &[LayerInput], at: DateTime<Utc>) -> Vec<UtcInterval> {
    let from = at
        .checked_sub_signed(Duration::seconds(60))
        .unwrap_or(DateTime::<Utc>::MIN_UTC);
    let until = at
        .checked_add_signed(Duration::days(ON_CALL_HOURS_LOOKAHEAD_DAYS))
        .unwrap_or(DateTime::<Utc>::MAX_UTC);
    schedule_on_call_hours(layers, from, until)
}

/// When the off hours of a schedule nobody is on call in at `at` end, by its on-call `hours`
/// ([`on_call_hours_around`]). `None` inside them, whoever is in the layers: nobody on call then
/// is a gap. Their first seconds count as off hours until they settle: the engine puts the first
/// person of a turn on call a second after the hours begin.
pub(crate) fn off_hours_among(hours: &[UtcInterval], at: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let inside = hours.iter().find(|(start, end)| *start <= at && at < *end);
    if let Some((start, end)) = inside {
        let settled_at = *start + Duration::seconds(ON_CALL_HOURS_SETTLE_SECONDS);
        return (at < settled_at && settled_at < *end).then_some(settled_at);
    }
    let starts = hours.iter().map(|(start, _)| *start);
    starts.filter(|start| at < *start).min()
}

/// When the off hours of a schedule nobody is on call in at `at` end
/// (`ScheduleOnCallHours.getOffHoursAt`): it covers only its layers' active hours, `at` is outside
/// them, and they begin then. `None` when nobody on call is a gap: a schedule that covers around
/// the clock, one inside its hours, and one whose hours do not come. What its roster, a page, the
/// preview of who is paged and Setup health go by.
pub fn off_hours_until(
    covers_only_active_hours: bool,
    layers: &[LayerInput],
    at: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if !covers_only_active_hours {
        return None;
    }
    off_hours_among(&on_call_hours_around(layers, at), at)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANA: &str = "ana";
    const BEN: &str = "ben";
    const CAROL: &str = "carol";
    const IVY: &str = "ivy";
    const PAYMENTS: &str = "payments";
    const ROTA: &str = "rota";

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default()
    }

    /// Ana is away from an hour ago for three hours, for every policy, and `cover` covers.
    fn away(cover: Option<&str>) -> UserOverrideRecord {
        UserOverrideRecord {
            override_user_id: ANA.to_string(),
            route_alerts_to_user_id: cover.map(str::to_string),
            on_call_duty_policy_id: None,
            on_call_duty_policy_schedule_id: None,
            starts_at: now() - Duration::hours(1),
            ends_at: now() + Duration::hours(2),
            cover_is_no_member: false,
        }
    }

    /// The same for one policy.
    fn of(policy: &str, ov: UserOverrideRecord) -> UserOverrideRecord {
        UserOverrideRecord {
            on_call_duty_policy_id: Some(policy.to_string()),
            ..ov
        }
    }

    /// The same for one schedule.
    fn on(schedule: &str, ov: UserOverrideRecord) -> UserOverrideRecord {
        UserOverrideRecord {
            on_call_duty_policy_schedule_id: Some(schedule.to_string()),
            ..ov
        }
    }

    /// The same, begun `minutes` ago.
    fn since(minutes: i64, ov: UserOverrideRecord) -> UserOverrideRecord {
        UserOverrideRecord {
            starts_at: now() - Duration::minutes(minutes),
            ..ov
        }
    }

    /// Ivy, who has only been invited, is to cover for Ana.
    fn ivy_covers() -> UserOverrideRecord {
        UserOverrideRecord {
            cover_is_no_member: true,
            ..away(Some(IVY))
        }
    }

    /// Who covers for Ana at `at` where `context` is asked about: "nobody" while they are skipped.
    fn covered_by(
        overrides: &[UserOverrideRecord],
        context: OverrideContext<'_>,
        at: DateTime<Utc>,
    ) -> Option<String> {
        let decides = UserOverrideUtil::in_force(overrides, context, "ANA", at)?;
        let cover = decides.route_alerts_to_user_id.clone();
        Some(cover.unwrap_or_else(|| "nobody".to_string()))
    }

    #[test]
    fn the_override_that_decides_is_the_narrowest_then_the_first_to_begin_then_the_first_given() {
        let of_policy = OverrideContext::of_policy(Some(PAYMENTS));
        let decides = |overrides: &[UserOverrideRecord], context: OverrideContext<'_>| {
            covered_by(overrides, context, now())
        };
        // One of another policy, on a schedule where none is asked about, or of somebody else.
        let of_bens = UserOverrideRecord {
            override_user_id: BEN.to_string(),
            ..away(Some(CAROL))
        };
        let others = [
            of("search", away(Some(CAROL))),
            on(ROTA, away(Some(CAROL))),
            of_bens,
        ];
        assert_eq!(decides(&others, of_policy), None);
        // A cover before a skip as narrow, and the policy's own before one for every policy.
        let own = [
            of(PAYMENTS, away(None)),
            since(90, away(Some(BEN))),
            of(PAYMENTS, away(Some(CAROL))),
        ];
        assert_eq!(decides(&own, of_policy).as_deref(), Some(CAROL));
        assert_eq!(
            decides(&own, OverrideContext::of_policy(None)).as_deref(),
            Some(BEN)
        );
        // The schedule's own before the policy's.
        let schedules = [of(PAYMENTS, away(Some(CAROL))), on(ROTA, away(None))];
        let in_rota = OverrideContext::in_schedule(ROTA).for_policy(Some(PAYMENTS));
        assert_eq!(decides(&schedules, in_rota).as_deref(), Some("nobody"));
        // Of two as narrow the one that began first, and of two that began together the first.
        let together = [
            since(5, away(Some(BEN))),
            since(10, away(Some(CAROL))),
            since(10, away(Some("dan"))),
        ];
        assert_eq!(decides(&together, of_policy).as_deref(), Some(CAROL));
    }

    /// Paging and who is told of it read one rule: from the start on, and not at the end.
    #[test]
    fn an_override_decides_from_its_start_until_its_end() {
        let context = OverrideContext::of_policy(None);
        let covers = away(Some(BEN));
        let (starts_at, ends_at) = (covers.starts_at, covers.ends_at);
        let overrides = [covers];
        let moment = Duration::microseconds(1);
        for (at, is_covered) in [
            (starts_at - moment, false),
            (starts_at, true),
            (ends_at - moment, true),
            (ends_at, false),
        ] {
            assert_eq!(
                covered_by(&overrides, context, at).is_some(),
                is_covered,
                "{at}"
            );
        }
    }

    #[test]
    fn a_cover_who_is_no_member_gives_way_to_one_who_is() {
        let context = OverrideContext::of_policy(Some(PAYMENTS));
        let covers = |overrides: &[UserOverrideRecord]| covered_by(overrides, context, now());
        // Nobody else to cover: it is still what decides, and says whom the page was to go to.
        let alone = [of(PAYMENTS, ivy_covers())];
        assert_eq!(covers(&alone).as_deref(), Some(IVY));
        let or_nobody = [of(PAYMENTS, ivy_covers()), away(None)];
        assert_eq!(covers(&or_nobody).as_deref(), Some(IVY));
        // A wider one names somebody who can be paged.
        let or_carol = [of(PAYMENTS, ivy_covers()), away(Some(CAROL))];
        assert_eq!(covers(&or_carol).as_deref(), Some(CAROL));
        // Nobody else in force at the moment.
        let later = UserOverrideRecord {
            starts_at: now() + Duration::minutes(1),
            ..away(Some(CAROL))
        };
        assert_eq!(
            covers(&[of(PAYMENTS, ivy_covers()), later]).as_deref(),
            Some(IVY)
        );
    }

    /// Ana is on call for a day from six hours ago, then Ben, then Ana.
    fn rota() -> LayerInput {
        LayerInput {
            layer_id: "layer".to_string(),
            priority: 1,
            config: LayerConfig {
                start_date_time_of_layer: now() - Duration::hours(6),
                hand_off_time: now() + Duration::hours(18),
                rotation: RotationInterval::new(RotationUnit::Day, 1),
                restriction_times: RestrictionTimes::default(),
                timezone: Some("UTC".to_string()),
            },
            users: vec![ANA.to_string(), BEN.to_string()],
            holidays: Vec::new(),
        }
    }

    #[test]
    fn whoever_is_away_keeps_the_turn_of_a_cover_who_is_no_member() {
        let shifts = |overrides: &[UserOverrideRecord]| {
            let day = (now() - Duration::hours(6), now() + Duration::hours(18));
            let context = OverrideContext::in_schedule(ROTA);
            let caps = SimulationCaps::default();
            let resolved =
                ScheduleResolution::resolve(&[rota()], overrides, context, day.0, day.1, caps);
            let of_event = |event: ScheduleEvent| {
                let hours = |at: DateTime<Utc>| (at - now()).num_hours();
                (event.user_id, hours(event.starts_at), hours(event.ends_at))
            };
            resolved
                .events
                .into_iter()
                .map(of_event)
                .collect::<Vec<_>>()
        };
        let all_day = vec![(ANA.to_string(), -6, 18)];
        assert_eq!(shifts(&[ivy_covers()]), all_day);
        // Nor does the turn go to the next person, whom only a wider override says so of.
        assert_eq!(shifts(&[on(ROTA, ivy_covers()), away(None)]), all_day);
        // Somebody who can be paged takes it.
        let covered = vec![
            (ANA.to_string(), -6, -1),
            (CAROL.to_string(), -1, 2),
            (ANA.to_string(), 2, 18),
        ];
        assert_eq!(
            shifts(&[on(ROTA, ivy_covers()), away(Some(CAROL))]),
            covered
        );
    }

    /// The turn a roster keeps says whether an override put its person there.
    #[test]
    fn a_turn_is_somebodys_own_unless_an_override_gave_it_to_them() {
        let on_call = |overrides: &[UserOverrideRecord]| {
            let context = OverrideContext::in_schedule(ROTA);
            let roster =
                ScheduleResolution::roster_snapshot(&[rota()], overrides, context, false, now());
            let is_own = roster.roster_turn_key.as_deref().is_some_and(is_own_turn);
            (roster.current_user_id.unwrap_or_default(), is_own)
        };
        for (overrides, person, is_own) in [
            (vec![], ANA, true),
            (vec![ivy_covers()], ANA, true),
            (vec![away(Some(CAROL))], CAROL, false),
            (
                vec![on(ROTA, ivy_covers()), away(Some(CAROL))],
                CAROL,
                false,
            ),
            (vec![away(None)], BEN, false),
        ] {
            assert_eq!(on_call(&overrides), (person.to_string(), is_own));
        }
        assert!(!is_own_turn(""));
    }
}
