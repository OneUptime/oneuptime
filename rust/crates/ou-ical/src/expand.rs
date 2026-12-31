//! A calendar's events in a window of time: Node's `ExternalCalendarExpansion` and the worker it
//! ran ical.js in.

use crate::component::{parse, Component};
use crate::recurrence::Frequency;
use crate::series::{Series, Unreadable};
use crate::text::{clean_title, prepare};
use crate::time::{parse_duration, Time};
use crate::zone::{iana_zone, instant_in, Zones};
use chrono::{DateTime, Duration as Span, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

/// How far the calendar's rules may be followed in all, in periods of theirs. A rule that never
/// matches (a daily one on 30 February) is looked through up to the window's end, and an hourly
/// one from 1970 has half a million hours by then.
const MAX_PERIODS: u64 = 2_000_000;

/// Maximum root `VCALENDAR` components accepted in a single `.ics` input so crafted feeds cannot
/// multiply per-calendar parsing overhead.
const MAX_ROOT_CALENDARS: usize = 100;

/// The window of time whose events are kept: the ones that touch it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// Its first moment.
    pub starts_at: DateTime<Utc>,
    /// The first moment after it.
    pub ends_at: DateTime<Utc>,
}

/// How much is read of a calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most events kept: the ones nearest now, when the window holds more.
    pub max_events: usize,
    /// The longest title kept, in characters; a longer one is cut.
    pub max_title_length: usize,
    /// The most occurrences of events worked out.
    pub max_occurrences: usize,
    /// The most times looked at of the calendar's repeating events.
    pub max_steps: u64,
    /// The most times looked at of one repeating event: one that takes more is left out from
    /// there on.
    pub max_steps_per_event: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_events: 2_000,
            max_title_length: 500,
            max_occurrences: 20_000,
            max_steps: 200_000,
            max_steps_per_event: 50_000,
        }
    }
}

/// One event, or one time a repeating event happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarEvent {
    /// Its title on one line; empty for a private event, and for one without a title.
    pub title: String,
    /// When it starts: midnight UTC of its first day, for an all-day event.
    pub starts_at: DateTime<Utc>,
    /// When it ends: midnight UTC of the day after its last, for an all-day event.
    pub ends_at: DateTime<Utc>,
    /// Whether it lasts whole days.
    pub is_all_day: bool,
}

/// What a calendar holds in a window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CalendarEvents {
    /// The events kept, by when they start.
    pub events: Vec<CalendarEvent>,
    /// How many the window holds, kept or not.
    pub events_in_window: usize,
    /// Whether there are more than the ones kept, or a limit cut the reading short.
    pub has_more_events: bool,
    /// How many events were left out, whole or from some time on: they could not be read, or took
    /// too many steps.
    pub skipped_series: usize,
}

/// Why a text gives no events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarError {
    /// It is not a calendar: a sign-in page, an error page, or a calendar cut off half way.
    NotACalendar,
    /// It is a calendar written to take forever.
    TooComplex,
}

impl fmt::Display for CalendarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotACalendar => "the text is not an iCalendar file",
            Self::TooComplex => "the calendar takes too long to work out",
        })
    }
}

impl std::error::Error for CalendarError {}

/// The events the calendar `text` holds in `window`.
pub fn read_events(
    text: &str,
    now: DateTime<Utc>,
    window: Window,
    limits: &Limits,
) -> Result<CalendarEvents, CalendarError> {
    let prepared = prepare(text).ok_or(CalendarError::NotACalendar)?;
    let roots = parse(&prepared.lines).map_err(|_| CalendarError::NotACalendar)?;
    let calendars: Vec<&Component> = roots
        .iter()
        .filter(|root| root.name == "vcalendar")
        .collect();
    if calendars.is_empty() {
        return Err(CalendarError::NotACalendar);
    }
    if calendars.len() > MAX_ROOT_CALENDARS {
        return Err(CalendarError::TooComplex);
    }
    let periods_left = Cell::new(MAX_PERIODS);
    let zone_changes_left = Cell::new(crate::zone::MAX_CHANGES);
    let mut reading = Reading::new(window, limits, &periods_left, &zone_changes_left);
    for calendar in &calendars {
        reading.read_calendar(calendar)?;
        if reading.is_cut_short() {
            break;
        }
    }
    // The calendar's own zone, for the times that name none.
    let zone_name = calendars
        .iter()
        .map(|calendar| calendar.text("x-wr-timezone").trim().to_string())
        .find(|name| !name.is_empty());
    Ok(reading.kept(now, window, zone_name.as_deref()))
}

/// A moment as a calendar gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Moment {
    /// In UTC, or in a zone the file defines: seconds from the Unix epoch.
    Known(i64),
    Day(NaiveDate),
    /// On a wall clock, and the name of its zone when it gives one.
    Wall(NaiveDateTime, Option<Arc<str>>),
}

impl Moment {
    fn of(time: &Time) -> Self {
        if time.is_date {
            Self::Day(time.wall.date())
        } else if time.is_zoned() {
            Self::Known(time.instant())
        } else {
            Self::Wall(time.wall, time.zone_name.clone())
        }
    }
}

/// One time an event happens, as the calendar gives it.
#[derive(Debug, Clone)]
struct Occurrence {
    uid: Arc<str>,
    title: Arc<str>,
    starts: Moment,
    ends: Moment,
}

/// An event of a calendar, or an override of one of a repeating event's times.
#[derive(Debug)]
struct Event<'c> {
    component: &'c Component,
    uid: Arc<str>,
    title: Arc<str>,
    is_cancelled: bool,
    start: Time,
    end: Time,
}

impl<'c> Event<'c> {
    /// `None` for one that does not say when it starts: it is drawn nowhere.
    fn read(component: &'c Component, zones: &Zones<'_>) -> Result<Option<Self>, Unreadable> {
        let Some(start) = time_of(component, "dtstart", zones)? else {
            return Ok(None);
        };
        let end = match time_of(component, "dtend", zones)? {
            Some(end) => end,
            None => {
                // A date with no end is one day; a time with none, a moment.
                let fallback = if start.is_date {
                    Span::days(1)
                } else {
                    Span::zero()
                };
                let lasts = match component.first("duration") {
                    Some(property) => parse_duration(&property.value).unwrap_or(fallback),
                    None => fallback,
                };
                start
                    .plus(lasts)
                    .or_else(|| start.plus(fallback))
                    .ok_or(Unreadable)?
            }
        };
        let visibility = component.text("class").to_uppercase();
        let is_private = matches!(visibility.as_str(), "PRIVATE" | "CONFIDENTIAL");
        let title = if is_private {
            String::new()
        } else {
            component.text("summary")
        };
        Ok(Some(Self {
            component,
            uid: component.text("uid").into(),
            title: title.into(),
            is_cancelled: component.text("status").eq_ignore_ascii_case("CANCELLED"),
            start,
            end,
        }))
    }

    /// How long it lasts, as its end's clock moves on from its start's.
    fn lasts(&self) -> Result<Span, Unreadable> {
        match self.component.first("duration") {
            Some(property) => Ok(parse_duration(&property.value).unwrap_or_else(|| {
                if self.start.is_date {
                    Span::days(1)
                } else {
                    Span::zero()
                }
            })),
            None => Span::try_seconds(self.end.instant() - self.start.instant()).ok_or(Unreadable),
        }
    }
}

/// The time `component`'s property `name` gives, when it has one.
fn time_of(
    component: &Component,
    name: &str,
    zones: &Zones<'_>,
) -> Result<Option<Time>, Unreadable> {
    component
        .first(name)
        .map(|property| Time::parse(&property.value, property, zones).ok_or(Unreadable))
        .transpose()
}

/// The overrides of a repeating event's times, by the time each replaces.
#[derive(Debug, Default)]
struct Overrides<'c> {
    by_time: HashMap<String, (Time, Event<'c>)>,
    /// Those that also move every later occurrence (RANGE=THISANDFUTURE): when, and by what key.
    this_and_future: Vec<(i64, String)>,
}

impl<'c> Overrides<'c> {
    /// An override that cannot be read, or does not say what it replaces, is none.
    fn read(components: &[&'c Component], zones: &Zones<'_>) -> Self {
        let mut overrides = Self::default();
        for component in components {
            let Some(property) = component.first("recurrence-id") else {
                continue;
            };
            let replaces = Time::parse(&property.value, property, zones);
            let event = Event::read(component, zones).ok().flatten();
            let (Some(replaces), Some(event)) = (replaces, event) else {
                continue;
            };
            let key = replaces.id();
            if property.parameter("range") == Some("THISANDFUTURE") {
                overrides
                    .this_and_future
                    .push((replaces.instant(), key.clone()));
            }
            overrides.by_time.insert(key, (replaces, event));
        }
        overrides.this_and_future.sort_unstable();
        overrides
    }

    /// The override of the occurrence at `time`.
    fn at(&self, time: &Time) -> Option<&Event<'c>> {
        let found = self
            .by_time
            .get(&time.id())
            .or_else(|| self.by_time.get(&time.id_in_utc()?));
        found.map(|(_, event)| event)
    }

    /// The last override of this and every later occurrence that `time` comes after.
    fn moving(&self, time: &Time) -> Option<&(Time, Event<'c>)> {
        let at = time.instant();
        let before = self.this_and_future.partition_point(|(from, _)| *from < at);
        let (_, key) = self.this_and_future.get(before.checked_sub(1)?)?;
        self.by_time.get(key)
    }
}

/// A calendar being read: what it has given, and what it may still take.
#[derive(Debug)]
struct Reading<'l> {
    limits: &'l Limits,
    /// The window, a day wider each side: a time with no zone of its own is compared with it as
    /// if it were in UTC.
    starts: i64,
    ends: i64,
    horizon: NaiveDateTime,
    occurrences: Vec<Occurrence>,
    skipped_series: usize,
    steps: u64,
    periods_left: &'l Cell<u64>,
    zone_changes_left: &'l Cell<u64>,
    has_hit_step_limit: bool,
    has_hit_occurrence_limit: bool,
}

const SECONDS_PER_DAY: i64 = 24 * 60 * 60;

impl<'l> Reading<'l> {
    fn new(
        window: Window,
        limits: &'l Limits,
        periods_left: &'l Cell<u64>,
        zone_changes_left: &'l Cell<u64>,
    ) -> Self {
        let wider = Span::days(1);
        let ends = window.ends_at + wider;
        Self {
            limits,
            starts: (window.starts_at - wider).timestamp(),
            ends: ends.timestamp(),
            // A wall clock is at most 14 hours from UTC.
            horizon: (ends + wider).naive_utc(),
            occurrences: Vec::new(),
            skipped_series: 0,
            steps: 0,
            periods_left,
            zone_changes_left,
            has_hit_step_limit: false,
            has_hit_occurrence_limit: false,
        }
    }

    fn is_cut_short(&self) -> bool {
        self.has_hit_step_limit || self.has_hit_occurrence_limit
    }

    fn read_calendar(&mut self, calendar: &Component) -> Result<(), CalendarError> {
        let zones = Zones::of(
            calendar,
            self.horizon,
            self.zone_changes_left,
            self.periods_left,
        );
        let mut masters: HashSet<String> = HashSet::new();
        let mut overrides: HashMap<String, Vec<&Component>> = HashMap::new();
        let mut overridden: Vec<String> = Vec::new();
        let mut events: Vec<&Component> = Vec::new();
        // One with no UID, or a UID seen before, is an event of its own.
        let mut on_their_own: Vec<&Component> = Vec::new();
        let components = calendar
            .components
            .iter()
            .filter(|component| component.name == "vevent");
        for component in components {
            let uid = component.text("uid");
            if component.has("recurrence-id") {
                if !overrides.contains_key(&uid) {
                    overridden.push(uid.clone());
                }
                overrides.entry(uid).or_default().push(component);
            } else if !uid.is_empty() && masters.insert(uid) {
                events.push(component);
            } else {
                on_their_own.push(component);
            }
        }
        // So is an override whose event is not in the file.
        for uid in overridden.iter().filter(|uid| !masters.contains(*uid)) {
            on_their_own.extend(overrides.remove(uid).unwrap_or_default());
        }

        let masters = events.into_iter().map(|component| {
            let of_it = overrides.get(&component.text("uid"));
            (
                component,
                of_it.map(Vec::as_slice).unwrap_or_default(),
                true,
            )
        });
        let others = on_their_own
            .into_iter()
            .map(|component| (component, &[][..], false));
        for (component, overrides, is_master) in masters.chain(others) {
            if self.is_cut_short() {
                return Ok(());
            }
            // One event that cannot be read is left out; the rest still are read.
            if self
                .read_event(component, overrides, is_master, &zones)
                .is_err()
            {
                self.skipped_series += 1;
            }
            if self.periods_left.get() == 0 || zones.took_too_much() {
                return Err(CalendarError::TooComplex);
            }
        }
        Ok(())
    }

    fn read_event(
        &mut self,
        component: &Component,
        overrides: &[&Component],
        is_master: bool,
        zones: &Zones<'_>,
    ) -> Result<(), Unreadable> {
        let Some(event) = Event::read(component, zones)? else {
            return Ok(());
        };
        let is_repeating = component.has("rrule") || component.has("rdate");
        if !is_repeating || !is_master {
            self.keep(&event, &event.start, &event.end);
            return Ok(());
        }
        let series = Series::read(component, &event.start, zones)?;
        // A rule that steps by the minute or the second is never a calendar's event, nor is one
        // that steps by the hour that of an all-day event.
        let steps_too_often = series.rules.iter().any(|rule| match rule.frequency {
            Frequency::Secondly | Frequency::Minutely => true,
            Frequency::Hourly => event.start.is_date,
            _ => false,
        });
        if steps_too_often {
            return Err(Unreadable);
        }
        self.read_series(&event, &series, &Overrides::read(overrides, zones))
    }

    /// The times a repeating event happens in the window, each as its override has it.
    fn read_series(
        &mut self,
        event: &Event<'_>,
        series: &Series,
        overrides: &Overrides<'_>,
    ) -> Result<(), Unreadable> {
        let lasts = event.lasts()?;
        let seconds = lasts.num_seconds().max(0);
        let mut steps_of_event = 0;
        let mut end = Ok(());
        for time in series.times(self.horizon, self.periods_left) {
            steps_of_event += 1;
            self.steps += 1;
            if self.steps > self.limits.max_steps {
                self.has_hit_step_limit = true;
                end = Err(Unreadable);
                break;
            }
            if steps_of_event > self.limits.max_steps_per_event {
                end = Err(Unreadable);
                break;
            }
            let at = time.instant();
            if at > self.ends {
                break;
            }
            let is_kept = if let Some(replaced) = overrides.at(&time) {
                self.keep(replaced, &replaced.start, &replaced.end)
            } else if let Some((from, moved)) = overrides.moving(&time) {
                // As far from its own time as the override is from the one it replaces.
                let by = moved.start.wall.signed_duration_since(from.wall);
                let start = moved
                    .start
                    .at(time.wall.checked_add_signed(by).ok_or(Unreadable)?);
                let end = start.plus(moved.lasts()?).ok_or(Unreadable)?;
                self.keep(moved, &start, &end)
            } else if at.saturating_add(seconds).saturating_add(SECONDS_PER_DAY) >= self.starts {
                let end = time.plus(lasts).ok_or(Unreadable)?;
                self.keep(event, &time, &end)
            } else {
                true
            };
            if !is_kept {
                break;
            }
        }
        end?;
        // An override that brings a time from past the window into it: its own time was not
        // reached above.
        let mut brought: Vec<&(Time, Event<'_>)> = overrides
            .by_time
            .values()
            .filter(|(replaces, _)| replaces.instant() > self.ends)
            .collect();
        brought.sort_unstable_by_key(|(replaces, _)| replaces.instant());
        for (_, event) in brought {
            if !self.keep(event, &event.start, &event.end) {
                break;
            }
        }
        Ok(())
    }

    /// Keeps `event` at a time it happens, when that touches the window and it is not called off.
    /// False once no more may be kept.
    fn keep(&mut self, event: &Event<'_>, start: &Time, end: &Time) -> bool {
        if event.is_cancelled
            || start.instant() > self.ends
            || end.instant().max(start.instant()) < self.starts
        {
            return true;
        }
        if self.occurrences.len() >= self.limits.max_occurrences {
            self.has_hit_occurrence_limit = true;
            return false;
        }
        self.occurrences.push(Occurrence {
            uid: Arc::clone(&event.uid),
            title: Arc::clone(&event.title),
            starts: Moment::of(start),
            ends: Moment::of(end),
        });
        true
    }

    /// What was read, every time placed in its zone and held to the window, the events nearest
    /// `now` kept when there are too many.
    fn kept(self, now: DateTime<Utc>, window: Window, zone_name: Option<&str>) -> CalendarEvents {
        let moments = Moments::new(zone_name);
        let mut seen = HashSet::new();
        let mut events = Vec::new();
        for occurrence in &self.occurrences {
            let Some(event) = moments.event(occurrence, self.limits.max_title_length) else {
                continue;
            };
            let is_moment = event.starts_at == event.ends_at;
            let touches = event.starts_at < window.ends_at && event.ends_at > window.starts_at;
            // A moment exactly at the window's start still belongs to it.
            let starts_in = event.starts_at >= window.starts_at && event.starts_at < window.ends_at;
            if !(touches || is_moment && starts_in) {
                continue;
            }
            // One per event and start: a calendar can hold the same event twice.
            let key = (
                Arc::clone(&occurrence.uid),
                event.starts_at,
                event.title.clone(),
            );
            if seen.insert(key) {
                events.push(event);
            }
        }
        let events_in_window = events.len();
        let has_more_events = events_in_window > self.limits.max_events || self.is_cut_short();
        if events_in_window > self.limits.max_events {
            events.sort_by_key(|event| distance(event, now));
            events.truncate(self.limits.max_events);
        }
        events.sort_by(|a, b| {
            (a.starts_at, a.ends_at, &a.title).cmp(&(b.starts_at, b.ends_at, &b.title))
        });
        CalendarEvents {
            events,
            events_in_window,
            has_more_events,
            skipped_series: self.skipped_series,
        }
    }
}

/// How far an event is from `now`: not at all while it is on.
fn distance(event: &CalendarEvent, now: DateTime<Utc>) -> Span {
    if event.starts_at > now {
        event.starts_at - now
    } else if event.ends_at < now {
        now - event.ends_at
    } else {
        Span::zero()
    }
}

/// Places a calendar's times: a wall clock in its TZID's zone, or the calendar's own, or UTC; a
/// date at midnight UTC of that day.
struct Moments {
    calendar_zone: ou_tz::Tz,
    /// Per-calendar cache of resolved TZID strings so repeated occurrences do not re-scan IANA
    /// timezone variants thousands of times for the same unrecognized TZID.
    zone_cache: std::cell::RefCell<HashMap<Arc<str>, Option<ou_tz::Tz>>>,
}

impl Moments {
    fn new(zone_name: Option<&str>) -> Self {
        Self {
            calendar_zone: zone_name.and_then(iana_zone).unwrap_or(ou_tz::UTC),
            zone_cache: std::cell::RefCell::new(HashMap::new()),
        }
    }

    fn resolve_zone(&self, name: &Arc<str>) -> Option<ou_tz::Tz> {
        let mut cache = self.zone_cache.borrow_mut();
        if let Some(cached) = cache.get(name) {
            return *cached;
        }
        let resolved = iana_zone(name);
        cache.insert(Arc::clone(name), resolved);
        resolved
    }

    fn instant(&self, moment: &Moment) -> Option<DateTime<Utc>> {
        match moment {
            Moment::Known(seconds) => DateTime::from_timestamp(*seconds, 0),
            Moment::Day(day) => Some(day.and_time(NaiveTime::MIN).and_utc()),
            Moment::Wall(wall, name) => {
                let zone = name.as_ref().and_then(|n| self.resolve_zone(n));
                instant_in(zone.unwrap_or(self.calendar_zone), *wall)
            }
        }
    }

    fn event(&self, occurrence: &Occurrence, max_title_length: usize) -> Option<CalendarEvent> {
        let starts_at = self.instant(&occurrence.starts)?;
        let is_all_day = matches!(occurrence.starts, Moment::Day(_));
        let ends_at = self.instant(&occurrence.ends);
        let ends_at = if is_all_day {
            // An all-day event lasts whole days, at least one.
            ends_at
                .filter(|_| matches!(occurrence.ends, Moment::Day(_)))
                .filter(|ends_at| *ends_at > starts_at)
                .unwrap_or(starts_at + Span::days(1))
        } else {
            ends_at
                .filter(|ends_at| *ends_at >= starts_at)
                .unwrap_or(starts_at)
        };
        Some(CalendarEvent {
            title: clean_title(&occurrence.title, max_title_length),
            starts_at,
            ends_at,
            is_all_day,
        })
    }
}
