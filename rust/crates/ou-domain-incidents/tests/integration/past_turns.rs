//! Whose turn it is in a schedule layer with restriction times, where a turn that has none of their
//! hours is passed to nobody: it is found at once however old the layer is, however many hours
//! it has and however long its turns last, and it is whoever it is when every turn since the
//! layer began is gone through, one after the other.

use chrono::{DateTime, Duration, Utc};
use ou_domain_incidents::schedule_math::{
    align_to_rotation_grid, layer_active_windows, parse_timezone, DailyRestriction, DayOfWeek,
    HolidayDates, LayerConfig, LayerInput, OverrideContext, RestrictionTimes, RestrictionType,
    RotationInterval, RotationUnit, ScheduleResolution, SimulationCaps, WallClockTime,
    WeeklyRestriction,
};
use std::time::Instant;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DAYS: [DayOfWeek; 7] = [
    DayOfWeek::Monday,
    DayOfWeek::Tuesday,
    DayOfWeek::Wednesday,
    DayOfWeek::Thursday,
    DayOfWeek::Friday,
    DayOfWeek::Saturday,
    DayOfWeek::Sunday,
];

const UNITS: [RotationUnit; 5] = [
    RotationUnit::Hour,
    RotationUnit::Day,
    RotationUnit::Week,
    RotationUnit::Month,
    RotationUnit::Year,
];

/// Who is on call, from when until when.
type Shift = (String, DateTime<Utc>, DateTime<Utc>);

fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    text.parse()
}

/// A layer of three people that hands off from `start` on, every `count` `unit`s on `zone`'s
/// clock.
fn layer(start: DateTime<Utc>, unit: RotationUnit, count: u32, zone: &str) -> LayerInput {
    LayerInput {
        layer_id: "layer".to_string(),
        priority: 1,
        users: ["ana", "ben", "carol"].map(str::to_string).to_vec(),
        config: LayerConfig {
            start_date_time_of_layer: start,
            hand_off_time: start,
            rotation: RotationInterval::new(unit, count),
            restriction_times: RestrictionTimes::default(),
            timezone: Some(zone.to_string()),
        },
        holidays: Vec::new(),
    }
}

fn time_of_day(second: u32) -> WallClockTime {
    WallClockTime::new(second / 3600, second / 60 % 60, second % 60)
}

/// On call each day from one second of it to another, overnight where that is the earlier one.
fn each_day(from: u32, until: u32) -> RestrictionTimes {
    RestrictionTimes {
        restriction_type: RestrictionType::Daily,
        day_restriction_times: Some(DailyRestriction {
            start_time: time_of_day(from),
            end_time: time_of_day(until),
        }),
        weekly_restriction_times: Vec::new(),
    }
}

/// On call each week from one second of it to another, over the weekend where that is the earlier
/// one.
fn each_week(windows: impl IntoIterator<Item = (u32, u32)>) -> RestrictionTimes {
    let end_of = |second: u32| {
        let day = DAYS[(second / 86_400) as usize % DAYS.len()];
        (day, time_of_day(second % 86_400))
    };
    let window = |(from, until)| {
        let ((start_day, start_time), (end_day, end_time)) = (end_of(from), end_of(until));
        WeeklyRestriction {
            start_day,
            start_time,
            end_day,
            end_time,
        }
    };
    RestrictionTimes {
        restriction_type: RestrictionType::Weekly,
        day_restriction_times: None,
        weekly_restriction_times: windows.into_iter().map(window).collect(),
    }
}

/// What the schedule says of `layer` alone over `[from, until)`.
fn on_call(layer: &LayerInput, from: DateTime<Utc>, until: DateTime<Utc>) -> Vec<Shift> {
    let layers = std::slice::from_ref(layer);
    let (none, whole) = (OverrideContext::default(), SimulationCaps::default());
    let resolved = ScheduleResolution::resolve(layers, &[], none, from, until, whole);
    assert!(!resolved.truncated, "{layer:?}");
    let shifts = resolved.events.into_iter();
    shifts
        .map(|event| (event.user_id, event.starts_at, event.ends_at))
        .collect()
}

/// An hourly rotation of three quarters of a century, on call for some of every hour of the week.
/// The time a schedule takes to read was that of every turn since its layer began, times that of
/// every hour of the week it is on call: minutes, for this one.
#[test]
fn an_old_layer_of_many_hours_is_read_at_once() -> TestResult {
    let (from, until) = (at("2026-11-01T00:00:00Z")?, at("2026-11-03T00:00:00Z")?);
    let start = at("1950-01-01T05:00:00Z")?;
    let most_of_every_hour = |zone| {
        let mut layer = layer(start, RotationUnit::Hour, 1, zone);
        layer.config.restriction_times =
            each_week((0..7 * 24).map(|hour| (hour * 3600, hour * 3600 + 45 * 60)));
        layer
    };

    let began = Instant::now();
    let in_panama = on_call(&most_of_every_hour("America/Panama"), from, until);
    let in_new_york = on_call(&most_of_every_hour("America/New_York"), from, until);
    assert!(
        began.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        began.elapsed()
    );
    // Panama's clock was never changed in all that time: no turn is without hours, so each is whose
    // it is when the layer is on call around the clock.
    let around_the_clock = layer(start, RotationUnit::Hour, 1, "America/Panama");
    let expected: Vec<Shift> = on_call(&around_the_clock, from, until)
        .into_iter()
        .map(|(who, start, _)| (who, start, start + Duration::minutes(45)))
        .collect();
    assert_eq!(expected.len(), 48);
    assert_eq!(in_panama, expected);
    // New York has an hour twice on that Sunday, and is on call in the first of the two.
    assert_eq!(in_new_york.len(), 47);
    Ok(())
}

/// A first turn of six centuries, from the day the layer starts to its first hand-off: only the
/// days asked about are cut to the layer's hours.
#[test]
fn a_first_turn_of_centuries_is_read_at_once() -> TestResult {
    let (from, until) = (at("2026-06-01T00:00:00Z")?, at("2026-06-02T00:00:00Z")?);
    let mut long_first = layer(at("1400-01-01T00:00:00Z")?, RotationUnit::Week, 1, "UTC");
    long_first.config.hand_off_time = at("2026-07-01T00:00:00Z")?;
    long_first.config.restriction_times =
        each_week((0..7 * 24).map(|hour| (hour * 3600, hour * 3600 + 45 * 60)));

    let began = Instant::now();
    let found = on_call(&long_first, from, until);
    assert!(
        began.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(found.len(), 24);
    assert!(found.iter().all(|(who, _, _)| who == "ana"));
    Ok(())
}

/// A turn that ends with the last moment a date can hold is read no further than what is asked
/// about: a sum no date can hold ended the run that works out who is on call in every schedule
/// (#16963).
#[test]
fn a_turn_longer_than_dates_go_is_read_with_restriction_times() -> TestResult {
    let start = at("2026-06-01T00:00:00Z")?;
    let (from, until) = (start + Duration::days(7), start + Duration::days(8));
    let nine_to_five = [(from + Duration::hours(9), from + Duration::hours(17))];
    let at_night = [
        (from, from + Duration::hours(6)),
        (
            from + Duration::hours(22),
            until - Duration::milliseconds(1),
        ),
    ];
    let over_the_week_s_end = [(from, from + Duration::hours(6))];
    for unit in UNITS {
        for count in [u32::MAX, 300_000, 9_000_000] {
            for (hours, expected) in [
                (each_day(9 * 3600, 17 * 3600), &nine_to_five[..]),
                (each_day(22 * 3600, 6 * 3600), &at_night[..]),
                (each_week([(9 * 3600, 17 * 3600)]), &nine_to_five[..]),
                (
                    each_week([(6 * 86_400, 6 * 3600)]),
                    &over_the_week_s_end[..],
                ),
            ] {
                let mut long = layer(start, unit, count, "UTC");
                long.config.restriction_times = hours;
                let expected: Vec<Shift> = expected
                    .iter()
                    .map(|(start, end)| ("ana".to_string(), *start, *end))
                    .collect();
                assert_eq!(on_call(&long, from, until), expected, "{long:?}");
            }
        }
    }
    Ok(())
}

/// Samoa left out 30 December 2011, and with it the hand-off of that day: the turn that was to
/// begin with it has no time, and is passed to nobody. Nobody was on call from then on.
#[test]
fn a_day_a_country_left_out_is_nobodys_turn() -> TestResult {
    // Midnight in Samoa, where it is a day earlier until then.
    let mut daily = layer(
        at("2011-12-27T10:00:00Z")?,
        RotationUnit::Day,
        1,
        "Pacific/Apia",
    );
    daily.config.restriction_times = each_day(9 * 3600, 17 * 3600);
    let found = on_call(
        &daily,
        at("2011-12-27T10:00:00Z")?,
        at("2012-01-01T10:00:00Z")?,
    );
    let hours = |who: &str, from: &str| -> Result<Shift, chrono::ParseError> {
        Ok((who.to_string(), at(from)?, at(from)? + Duration::hours(8)))
    };
    let (first, last) = (found[..3].to_vec(), found[3..].to_vec());
    assert_eq!(
        first,
        [
            hours("ana", "2011-12-27T19:00:00Z")?,
            hours("ben", "2011-12-28T19:00:00Z")?,
            hours("carol", "2011-12-29T19:00:00Z")?,
        ]
    );
    // 31 December, and New Year's Day.
    assert_eq!(
        last,
        [
            hours("ana", "2011-12-30T19:00:00Z")?,
            hours("ben", "2011-12-31T19:00:00Z")?,
        ]
    );
    // Whoever it is a month later has it by the days that were.
    let later = on_call(
        &daily,
        at("2012-01-30T19:00:00Z")?,
        at("2012-01-30T20:00:00Z")?,
    );
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].0, ["ana", "ben", "carol"][(3 + 31) % 3]);
    Ok(())
}

/// Numbers in an order that is the same in every run.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, limit: u32) -> u32 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut next = self.0;
        next = (next ^ (next >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        next = (next ^ (next >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((next ^ (next >> 31)) % u64::from(limit)) as u32
    }

    fn one_of<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u32) as usize]
    }

    /// A time of the day: often on the hour, and often in the hours that clocks are changed in.
    fn second_of_day(&mut self) -> u32 {
        let second = match self.below(3) {
            0 => self.below(4 * 3600),
            _ => self.below(86_400),
        };
        let whole = self.one_of(&[1, 60, 1800, 3600, 3600]);
        second / whole * whole
    }
}

/// Zones whose clocks are changed by an hour, by half of one and by two, at midnight, in the
/// night and in the evening, on a Saturday and on a Sunday, back for a month, and not at all.
const ZONES: [&str; 14] = [
    "America/New_York",
    "Europe/London",
    "Australia/Lord_Howe",
    "Antarctica/Troll",
    "Africa/Casablanca",
    "America/Santiago",
    "America/Havana",
    "America/Nuuk",
    "Africa/Cairo",
    "Asia/Beirut",
    "Asia/Gaza",
    "Pacific/Chatham",
    "Asia/Kolkata",
    "UTC",
];

/// A layer that begins in the weeks around a change of its zone's clock, and a time after it to
/// ask about.
fn some_layer(numbers: &mut Numbers) -> (LayerInput, DateTime<Utc>, DateTime<Utc>) {
    let zone = numbers.one_of(&ZONES);
    let tz = parse_timezone(Some(zone));
    let year = DateTime::UNIX_EPOCH + Duration::days(365 * i64::from(45 + numbers.below(11)));
    let changed = tz.change_after(year).unwrap_or(year);
    let hours = |numbers: &mut Numbers, most: u32| Duration::hours(numbers.below(most).into());
    let begins = changed - hours(numbers, 20 * 24);
    let unit = numbers.one_of(&[
        RotationUnit::Hour,
        RotationUnit::Hour,
        RotationUnit::Day,
        RotationUnit::Day,
        RotationUnit::Week,
        RotationUnit::Month,
    ]);
    let count = numbers.one_of(&[1, 1, 1, 2, 3, 5, 7, 12, 25]);
    let mut some = layer(begins, unit, count, zone);
    some.config.hand_off_time = match numbers.below(3) {
        0 => begins,
        1 => begins - hours(numbers, 900),
        _ => begins + hours(numbers, 200) + Duration::minutes(numbers.below(60).into()),
    };
    some.config.restriction_times = if numbers.below(3) == 0 {
        each_day(numbers.second_of_day(), numbers.second_of_day())
    } else {
        let windows: Vec<(u32, u32)> = (0..1 + numbers.below(4))
            .map(|_| {
                let from = numbers.one_of(&[5, 6, 6, 0, 2]) * 86_400 + numbers.second_of_day();
                // Within the day, or some days later and past the end of the week.
                let days = numbers.one_of(&[0, 0, 0, 1, 3]) * 86_400;
                let until = from / 86_400 * 86_400 + days + numbers.second_of_day();
                (from, until % (7 * 86_400))
            })
            .collect();
        each_week(windows)
    };
    let after = if unit == RotationUnit::Hour { 30 } else { 300 };
    let from = begins + hours(numbers, after * 24) + Duration::minutes(numbers.below(60).into());
    if numbers.below(3) == 0 {
        let day = (from + hours(numbers, 72)).date_naive();
        let last = day + Duration::days(numbers.below(2).into());
        some.holidays = vec![HolidayDates::new(None, day.to_string(), last.to_string())];
    }
    let until = from + Duration::seconds(1) + hours(numbers, 9 * 24);
    (some, from, until)
}

/// Who is on call in `layer` over `[from, until)`, found by going through every turn since the
/// layer began, and how many of them nobody was passed.
fn gone_through(
    layer: &LayerInput,
    from: DateTime<Utc>,
    until: DateTime<Utc>,
) -> (Vec<Shift>, usize) {
    let config = &layer.config;
    let tz = parse_timezone(config.timezone.as_deref());
    let no_holidays = LayerInput {
        holidays: Vec::new(),
        ..layer.clone()
    };
    let (mut shifts, mut passed_on, mut without_hours) = (Vec::new(), 0, 0);
    let mut start = config.start_date_time_of_layer;
    while start < until {
        let end = if config.hand_off_time > start {
            config.hand_off_time
        } else {
            align_to_rotation_grid(config.hand_off_time, config.rotation, tz, start).1
        };
        let who = &layer.users[passed_on % layer.users.len()];
        let in_window = layer_active_windows(layer, start.max(from), end.min(until));
        shifts.extend(
            in_window
                .into_iter()
                .map(|(start, end)| (who.clone(), start, end)),
        );
        if layer_active_windows(&no_holidays, start, end).is_empty() {
            without_hours += 1;
        } else {
            passed_on += 1;
        }
        start = end;
    }
    (shifts, without_hours)
}

#[test]
fn whose_turn_it_is_is_as_when_every_turn_is_gone_through() {
    let mut numbers = Numbers(2413);
    let (mut without_hours, mut with_somebody) = (0, 0);
    for number in 0..250 {
        let (some, from, until) = some_layer(&mut numbers);
        let (expected, passed_to_nobody) = gone_through(&some, from, until);
        // Of a night window, what its halves share when a clock is changed at midnight is one.
        let mut found: Vec<Shift> = Vec::new();
        for (who, start, end) in on_call(&some, from, until) {
            match found.last_mut() {
                Some(last) if last.0 == who && start < last.2 => last.2 = last.2.max(end),
                _ => found.push((who, start, end)),
            }
        }
        assert_eq!(
            found, expected,
            "layer {number}, from {from} until {until}: {some:?}"
        );
        without_hours += passed_to_nobody;
        with_somebody += usize::from(!found.is_empty());
    }
    // What is compared is not next to nothing.
    assert!(without_hours > 1_000, "{without_hours}");
    assert!(with_somebody > 150, "{with_somebody}");
}
