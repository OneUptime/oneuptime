//! When a repeating event happens: the times its rules give and its RDATEs, without its EXDATEs,
//! in their order.

use crate::component::Component;
use crate::recurrence::{Occurrences, Rule};
use crate::time::Time;
use crate::zone::Zones;
use chrono::{NaiveDate, NaiveDateTime};
use std::cell::Cell;
use std::collections::{HashSet, VecDeque};

/// An event's rules and the dates it lists.
#[derive(Debug)]
pub(crate) struct Series {
    start: Time,
    pub(crate) rules: Vec<Rule>,
    /// The times it lists besides its rules' (RDATE), in their order.
    listed: Vec<Time>,
    /// The times taken away (EXDATE).
    excluded: HashSet<i64>,
    /// The days taken away: every occurrence of one.
    excluded_days: HashSet<NaiveDate>,
}

/// A rule or a date of an event that cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unreadable;

/// Maximum number of `RRULE` properties permitted on a single `VEVENT`.
const MAX_RRULES_PER_EVENT: usize = 32;

impl Series {
    /// The series of `event`, which starts at `start`.
    pub(crate) fn read(
        event: &Component,
        start: &Time,
        zones: &Zones<'_>,
    ) -> Result<Self, Unreadable> {
        let mut rules = Vec::new();
        for property in event.all("rrule") {
            if rules.len() >= MAX_RRULES_PER_EVENT {
                return Err(Unreadable);
            }
            rules.push(Rule::parse(&property.value).ok_or(Unreadable)?);
        }
        let mut listed = Vec::new();
        for property in event.all("rdate") {
            // A list of periods of time is no list of starts.
            let is_periods = property
                .parameter("value")
                .is_some_and(|value| value.eq_ignore_ascii_case("PERIOD"));
            if is_periods {
                continue;
            }
            for value in property.value.split(',') {
                listed.push(Time::parse(value, property, zones).ok_or(Unreadable)?);
            }
        }
        if rules.is_empty() {
            // With no rule to say when it happens, its start is the first time it does.
            listed.push(start.clone());
        }
        listed.sort_by(Time::compare);
        let mut excluded = HashSet::new();
        let mut excluded_days = HashSet::new();
        for property in event.all("exdate") {
            for value in property.value.split(',') {
                let time = Time::parse(value, property, zones).ok_or(Unreadable)?;
                if time.is_date {
                    excluded_days.insert(time.wall.date());
                } else {
                    excluded.insert(time.instant());
                }
            }
        }
        Ok(Self {
            start: start.clone(),
            rules,
            listed,
            excluded,
            excluded_days,
        })
    }

    /// The times it happens, none past `horizon`. `periods_left` is how far the calendar's rules
    /// may still be followed.
    pub(crate) fn times<'s>(
        &'s self,
        horizon: NaiveDateTime,
        periods_left: &'s Cell<u64>,
    ) -> Times<'s> {
        Times {
            rules: self
                .rules
                .iter()
                .map(|rule| RuleTimes {
                    rule,
                    start: &self.start,
                    occurrences: rule.occurrences(
                        self.start.wall,
                        self.start.is_date,
                        horizon,
                        periods_left,
                    ),
                    next: None,
                    is_over: false,
                })
                .collect(),
            listed: self.listed.iter().collect(),
            series: self,
            last: None,
        }
    }

    fn excludes(&self, time: &Time) -> bool {
        self.excluded_days.contains(&time.wall.date()) || self.excluded.contains(&time.instant())
    }
}

/// The times one rule gives, the next one at hand.
#[derive(Debug)]
struct RuleTimes<'s> {
    rule: &'s Rule,
    start: &'s Time,
    occurrences: Occurrences<'s>,
    next: Option<Time>,
    is_over: bool,
}

impl RuleTimes<'_> {
    fn peek(&mut self) -> Option<&Time> {
        if self.next.is_none() && !self.is_over {
            self.next = self
                .occurrences
                .next()
                .map(|wall| self.start.at(wall))
                .filter(|time| {
                    let until = self.rule.until.as_ref();
                    until.is_none_or(|until| time.instant() <= until.instant())
                });
            self.is_over = self.next.is_none();
        }
        self.next.as_ref()
    }
}

/// When a series happens ([`Series::times`]).
#[derive(Debug)]
pub(crate) struct Times<'s> {
    series: &'s Series,
    rules: Vec<RuleTimes<'s>>,
    listed: VecDeque<&'s Time>,
    /// The last time given: one both a rule and the list give is given once.
    last: Option<i64>,
}

impl Times<'_> {
    /// The next time of any of the rules, or of the list, EXDATEs not yet taken away.
    fn next_of_any(&mut self) -> Option<Time> {
        let mut earliest: Option<(i64, Option<usize>)> =
            self.listed.front().map(|time| (time.instant(), None));
        for (index, rule) in self.rules.iter_mut().enumerate() {
            let Some(at) = rule.peek().map(Time::instant) else {
                continue;
            };
            if earliest.is_none_or(|(first, _)| at < first) {
                earliest = Some((at, Some(index)));
            }
        }
        match earliest? {
            (_, Some(index)) => self.rules.get_mut(index)?.next.take(),
            (_, None) => self.listed.pop_front().cloned(),
        }
    }
}

impl Iterator for Times<'_> {
    type Item = Time;

    fn next(&mut self) -> Option<Time> {
        loop {
            let time = self.next_of_any()?;
            let at = time.instant();
            if self.last == Some(at) || self.series.excludes(&time) {
                continue;
            }
            self.last = Some(at);
            return Some(time);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::parse;

    /// When the event of `lines` happens, the first ten times, up to the end of 2027.
    fn times(lines: &[&str]) -> Result<Vec<String>, String> {
        let mut text = vec!["BEGIN:VEVENT".to_string()];
        text.extend(lines.iter().map(ToString::to_string));
        text.push("END:VEVENT".to_string());
        let events = parse(&text).map_err(|_| "malformed")?;
        let event = events.first().ok_or("no event")?;
        let zones = Zones::default();
        let start = event
            .first("dtstart")
            .and_then(|property| Time::parse(&property.value, property, &zones))
            .ok_or("no start")?;
        let series = Series::read(event, &start, &zones).map_err(|_| "unreadable")?;
        let horizon = NaiveDate::from_ymd_opt(2028, 1, 1)
            .and_then(|day| day.and_hms_opt(0, 0, 0))
            .ok_or("no horizon")?;
        let periods = Cell::new(100_000);
        Ok(series
            .times(horizon, &periods)
            .take(10)
            .map(|time| time.id())
            .collect())
    }

    #[test]
    fn rdates_are_added_and_exdates_taken_away() -> Result<(), String> {
        assert_eq!(
            times(&[
                "DTSTART:20261101T220000Z",
                "RRULE:FREQ=MONTHLY;COUNT=3",
                "RDATE:20261115T220000Z,20261201T220000Z",
                "RDATE:20261020T220000Z",
                "EXDATE:20261110T220000Z,20261111T220000Z,20270101T220000Z",
            ])?,
            [
                "2026-10-20T22:00:00Z",
                "2026-11-01T22:00:00Z",
                "2026-11-15T22:00:00Z",
                "2026-12-01T22:00:00Z",
            ]
        );
        Ok(())
    }

    /// An EXDATE that is a date takes away that day's occurrences.
    #[test]
    fn a_day_taken_away_takes_its_occurrences() -> Result<(), String> {
        assert_eq!(
            times(&[
                "DTSTART:20261101T090000",
                "RRULE:FREQ=DAILY;BYHOUR=9,17;COUNT=6",
                "EXDATE;VALUE=DATE:20261102",
            ])?,
            [
                "2026-11-01T09:00:00",
                "2026-11-01T17:00:00",
                "2026-11-03T09:00:00",
                "2026-11-03T17:00:00",
            ]
        );
        assert_eq!(
            times(&[
                "DTSTART;VALUE=DATE:20261101",
                "RRULE:FREQ=DAILY;COUNT=3",
                "EXDATE;VALUE=DATE:20261102",
            ])?,
            ["2026-11-01", "2026-11-03"]
        );
        Ok(())
    }

    /// An event that only lists its dates happens at its start too; one of two rules at both's
    /// times, each once.
    #[test]
    fn every_source_of_dates_counts_once() -> Result<(), String> {
        assert_eq!(
            times(&["DTSTART:20261101T220000Z", "RDATE:20261115T220000Z"])?,
            ["2026-11-01T22:00:00Z", "2026-11-15T22:00:00Z"]
        );
        assert_eq!(
            times(&[
                "DTSTART:20261102T090000Z",
                "RRULE:FREQ=WEEKLY;COUNT=2",
                "RRULE:FREQ=DAILY;COUNT=2",
                "RDATE;VALUE=PERIOD:20261201T090000Z/PT1H",
            ])?,
            [
                "2026-11-02T09:00:00Z",
                "2026-11-03T09:00:00Z",
                "2026-11-09T09:00:00Z",
            ]
        );
        Ok(())
    }

    #[test]
    fn until_is_the_last_moment() -> Result<(), String> {
        let until = |until: &str| {
            let rule = format!("RRULE:FREQ=DAILY;UNTIL={until}");
            times(&["DTSTART:20261101T090000Z", &rule]).map(|times| times.len())
        };
        assert_eq!(until("20261103T090000Z")?, 3);
        assert_eq!(until("20261103T085959Z")?, 2);
        // A date is its first moment.
        assert_eq!(until("20261103")?, 2);
        Ok(())
    }

    #[test]
    fn what_cannot_be_read_is_said() {
        for line in ["RRULE:FREQ=OFTEN", "RDATE:soon", "EXDATE:20261103T"] {
            let said = times(&["DTSTART:20261101T090000Z", line]);
            assert_eq!(said, Err("unreadable".to_string()), "{line}");
        }
    }
}
