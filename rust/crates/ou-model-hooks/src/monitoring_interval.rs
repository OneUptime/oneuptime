//! How often a monitor is checked, its `monitoringInterval`: a cron expression, or a cadence in
//! words such as "every 5 minutes", "2h" or "hourly".

use crate::cron::CronExpression;
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use ou_db_pg::DbError;
use serde_json::Value;
use uuid::Uuid;

const MINUTE: Duration = Duration::minutes(1);

/// Over how long at most the probes' checks of an interval are spread: a monitor that is checked
/// once a day still is in the first hour of it.
const SPREAD_OVER_AT_MOST: Duration = Duration::hours(1);

/// The labels the Dashboard's schedule picker shows (`CronTab.PRESETS`), with their cron.
const PRESETS: &[(&str, &str)] = &[
    ("Every minute", "* * * * *"),
    ("Every 5 minutes", "*/5 * * * *"),
    ("Every 10 minutes", "*/10 * * * *"),
    ("Every 15 minutes", "*/15 * * * *"),
    ("Every 30 minutes", "*/30 * * * *"),
    ("Every hour", "0 * * * *"),
    ("Every 2 hours", "0 */2 * * *"),
    ("Every 3 hours", "0 */3 * * *"),
    ("Every 6 hours", "0 */6 * * *"),
    ("Every 12 hours", "0 */12 * * *"),
    ("Every day at midnight", "0 0 * * *"),
    ("Every day at 9:00 AM", "0 9 * * *"),
    ("Every Monday at 9:00 AM", "0 9 * * 1"),
    ("Every week (Sunday at midnight)", "0 0 * * 0"),
    ("Every month (1st at midnight)", "0 0 1 * *"),
    ("Every 3 months (1st at midnight)", "0 0 1 */3 *"),
    ("Every 6 months (1st at midnight)", "0 0 1 */6 *"),
    ("Every year (Jan 1st at midnight)", "0 0 1 1 *"),
];

/// The monitor form's interval dropdown (`DASHBOARD_DROPDOWN_LABELS`).
const DASHBOARD_DROPDOWN_LABELS: &[(&str, &str)] = &[
    ("every minute", "* * * * *"),
    ("every 2 minutes", "*/2 * * * *"),
    ("every 5 minutes", "*/5 * * * *"),
    ("every 10 minutes", "*/10 * * * *"),
    ("every 15 minutes", "*/15 * * * *"),
    ("every 30 minutes", "*/30 * * * *"),
    ("every hour", "0 * * * *"),
    ("every 2 hours", "0 */2 * * *"),
    ("every 3 hours", "0 */3 * * *"),
    ("every 6 hours", "0 */6 * * *"),
    ("every 12 hours", "0 */12 * * *"),
    ("every day", "0 0 * * *"),
];

/// One-word cadences (`ADVERB_LABELS`).
const ADVERB_LABELS: &[(&str, &str)] = &[
    ("minutely", "* * * * *"),
    ("hourly", "0 * * * *"),
    ("daily", "0 0 * * *"),
    ("nightly", "0 0 * * *"),
    ("weekly", "0 0 * * 0"),
    ("monthly", "0 0 1 * *"),
    ("yearly", "0 0 1 1 *"),
    ("annually", "0 0 1 1 *"),
];

/// Counts written as words (`SPELLED_NUMBERS`).
const SPELLED_NUMBERS: &[(&str, u32)] = &[
    ("a", 1),
    ("an", 1),
    ("one", 1),
    ("two", 2),
    ("three", 3),
    ("four", 4),
    ("five", 5),
    ("six", 6),
    ("seven", 7),
    ("eight", 8),
    ("nine", 9),
    ("ten", 10),
    ("eleven", 11),
    ("twelve", 12),
    ("fifteen", 15),
    ("twenty", 20),
    ("thirty", 30),
    ("sixty", 60),
];

const MINUTE_UNITS: &[&str] = &["m", "min", "mins", "minute", "minutes"];
const HOUR_UNITS: &[&str] = &["h", "hr", "hrs", "hour", "hours"];
const DAY_UNITS: &[&str] = &["d", "day", "days"];
const WEEK_UNITS: &[&str] = &["w", "week", "weeks"];

/// `value` as the cron expression it stands for, or `None` when it is no schedule that is ever
/// due and no cadence that OneUptime reads (`MonitoringIntervalUtil.toCronOrNull`).
pub fn normalize_interval(value: &str) -> Option<String> {
    read(value, Utc::now()).map(|(cron, _)| cron)
}

/// When a monitor with this interval is next checked after `now`, or `None` where the interval
/// cannot be read.
pub fn next_check_after(monitoring_interval: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    read(monitoring_interval, now)?.1.next_after(now)
}

/// How long a monitor with this interval goes between checks, at most, in milliseconds: the
/// longest gap between its next six from `now` on. `None` for an interval that cannot be read.
pub fn interval_in_ms(monitoring_interval: &str, now: DateTime<Utc>) -> Option<i64> {
    let (_, schedule) = read(monitoring_interval, now)?;
    Some(schedule.longest_gap(now)?.num_milliseconds())
}

/// When a monitor's probes check it next after `now`, or `None` where its interval cannot be read:
/// the one of [`next_probe_checks_after`] that is the monitor's own.
pub fn next_probe_check_after(
    monitor_id: Uuid,
    monitoring_interval: &str,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let checks = next_probe_checks_after(monitoring_interval, now)?;
    let own = usize::from(number_of(monitor_id)).checked_rem(checks.len())?;
    checks.get(own).copied()
}

/// When probes check the monitors with this interval next after `now`: one time for each minute
/// that a monitor may have as its own, from the first on. A monitor's is its [`number_of`] by how
/// many there are, which PostgreSQL works out with [`number_of_sql`].
///
/// Every 15 minutes is, as a cron, at :00, :15, :30 and :45: a probe had every such monitor to
/// check at once, four times an hour, and none in between. So where a schedule says only how often
/// ([`how_often`]), a monitor is checked its own number of minutes after each run, which leaves
/// its checks as far apart as they were. All its probes check it then, as they have to agree.
pub fn next_probe_checks_after(
    monitoring_interval: &str,
    now: DateTime<Utc>,
) -> Option<Vec<DateTime<Utc>>> {
    let (cron, schedule) = read(monitoring_interval, now)?;
    let next_run = schedule.next_after(now)?;
    let Some(interval) = how_often(&cron) else {
        return Some(vec![next_run]);
    };
    let own_minutes = 0..interval.min(SPREAD_OVER_AT_MOST).num_minutes();
    let checks = own_minutes.map(|own_minute| {
        let after_the_next_run = next_run + Duration::minutes(own_minute);
        let after_the_last_run = after_the_next_run - interval;
        if after_the_last_run > now {
            after_the_last_run
        } else {
            after_the_next_run
        }
    });
    Some(checks.collect())
}

/// A number of a monitor's own, from its id: the same on every server and after every upgrade.
fn number_of(monitor_id: Uuid) -> u16 {
    let [.., high, low] = monitor_id.into_bytes();
    u16::from_be_bytes([high, low])
}

/// [`number_of`] the monitor whose id `column` holds, in PostgreSQL.
pub fn number_of_sql(column: &str) -> String {
    format!("(get_byte(uuid_send({column}), 14) * 256 + get_byte(uuid_send({column}), 15))")
}

/// The interval of a schedule that says only how often, as the Dashboard's list of intervals and
/// every cadence in words do. `None` where it says when: `0 9 * * *` is checked at nine, and
/// `0,30 * * * *` on the hour and at half past.
fn how_often(cron: &str) -> Option<Duration> {
    let every = |step: &str, of: i64| {
        let step = step.strip_prefix("*/")?.parse::<i64>().ok()?;
        (step > 0 && of % step == 0).then_some(step)
    };
    let fields: Vec<&str> = cron.split(' ').collect();
    match *fields.as_slice() {
        ["0", "0", "*", "*", "0"] => Some(Duration::weeks(1)),
        ["0", "0", "*", "*", "*"] => Some(Duration::days(1)),
        ["0", "*", "*", "*", "*"] => Some(Duration::hours(1)),
        ["0", hours, "*", "*", "*"] => every(hours, 24).map(Duration::hours),
        [minutes, "*", "*", "*", "*"] => every(minutes, 60).map(Duration::minutes),
        _ => None,
    }
}

/// The interval as a monitor keeps it, a cron expression or none, or why it cannot be one
/// (`MonitoringIntervalValidator.validateAndNormalize`).
pub(crate) fn validate_and_normalize_monitoring_interval(
    value: Option<&Value>,
) -> Result<Value, DbError> {
    let written = match value {
        None | Some(Value::Null) => return Ok(Value::Null),
        Some(Value::String(text)) => text.trim().to_string(),
        Some(other) => other.to_string(),
    };
    if written.is_empty() {
        return Ok(Value::Null);
    }
    let now = Utc::now();
    let known = value
        .and_then(Value::as_str)
        .and_then(|value| read(value, now));
    let Some((cron, schedule)) = known else {
        return Err(DbError::BadData(format!(
            "Invalid Monitoring Interval \"{written}\". Expected a cron expression - use \"*/5 * * * *\" for every 5 minutes."
        )));
    };
    if schedule.longest_gap(now).is_some_and(|gap| gap < MINUTE) {
        return Err(DbError::BadData(format!(
            "Monitoring Interval \"{written}\" is faster than once a minute, which probes cannot deliver. Use \"* * * * *\" for the fastest supported schedule."
        )));
    }
    Ok(Value::String(cron))
}

/// The cron expression that `value` is or stands for, as it is written and as it is read.
fn read(value: &str, now: DateTime<Utc>) -> Option<(String, CronExpression)> {
    let collapsed = collapse_whitespace(value);
    if let Ok(schedule) = CronExpression::parse(&collapsed) {
        if schedule.next_after(now).is_some() {
            return Some((collapsed, schedule));
        }
    }
    let key = to_lookup_key(&collapsed);
    let loose_key = collapse_whitespace(&key.replace(['-', '_'], " "));
    let cron = label_cron(&key)
        .or_else(|| label_cron(&loose_key))
        .map(String::from)
        .or_else(|| from_duration_grammar(&key))
        .or_else(|| from_duration_grammar(&loose_key))?;
    let schedule = CronExpression::parse(&cron).ok()?;
    Some((cron, schedule))
}

/// Runs of whitespace (and no-break spaces) as one space, trimmed.
fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How a cadence is looked up: one space between words, no wrapping quotes or
/// trailing full stops, lower case (`MonitoringIntervalUtil.toLookupKey`).
fn to_lookup_key(value: &str) -> String {
    let collapsed = collapse_whitespace(value);
    let unquoted = collapsed
        .trim_start_matches(['"', '\''])
        .trim_end_matches(['"', '\'']);
    unquoted.trim_end_matches('.').trim().to_lowercase()
}

fn label_cron(key: &str) -> Option<&'static str> {
    PRESETS
        .iter()
        .find(|(label, _)| to_lookup_key(label) == key)
        .map(|(_, cron)| *cron)
        .or_else(|| {
            DASHBOARD_DROPDOWN_LABELS
                .iter()
                .chain(ADVERB_LABELS.iter())
                .find(|(label, _)| *label == key)
                .map(|(_, cron)| *cron)
        })
}

fn is_lower_word(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_lowercase())
}

/// `every 5 minutes`, `2h`, `every hour`, `ten minutes` (`fromDurationGrammar`):
/// `^(every\s+)?(?:(\d+)\s*|([a-z]+)\s+)?([a-z]+)$`.
fn from_duration_grammar(key: &str) -> Option<String> {
    let (has_every_prefix, rest) = match key.strip_prefix("every") {
        Some(after) if after.starts_with(char::is_whitespace) => (true, after.trim_start()),
        _ => (false, key),
    };

    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (count, unit) = if digits_len > 0 {
        let unit = rest[digits_len..].trim_start();
        let digits = &rest[..digits_len];
        // A count too long for a number is no count a cadence has.
        (Some(digits.parse::<u32>().unwrap_or(0)), unit)
    } else if let Some((word, unit)) = rest.split_once(char::is_whitespace) {
        if !is_lower_word(word) {
            return None;
        }
        let count = SPELLED_NUMBERS
            .iter()
            .find(|(spelled, _)| *spelled == word)
            .map(|(_, count)| *count)?;
        (Some(count), unit.trim_start())
    } else {
        (None, rest)
    };

    if !is_lower_word(unit) {
        return None;
    }

    let count = match count {
        Some(count) => count,
        None if has_every_prefix => 1,
        None => return None,
    };
    if count < 1 {
        return None;
    }

    if MINUTE_UNITS.contains(&unit) {
        return match count {
            1 => Some("* * * * *".to_string()),
            60 => Some("0 * * * *".to_string()),
            n if (2..=59).contains(&n) && 60 % n == 0 => Some(format!("*/{n} * * * *")),
            _ => None,
        };
    }
    if HOUR_UNITS.contains(&unit) {
        return match count {
            1 => Some("0 * * * *".to_string()),
            24 => Some("0 0 * * *".to_string()),
            n if (2..=23).contains(&n) && 24 % n == 0 => Some(format!("0 */{n} * * *")),
            _ => None,
        };
    }
    if DAY_UNITS.contains(&unit) {
        return (count == 1).then(|| "0 0 * * *".to_string());
    }
    if WEEK_UNITS.contains(&unit) {
        return (count == 1).then(|| "0 0 * * 0".to_string());
    }
    None
}

fn fnv1a32(text: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in text.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn mix32(mut hash: u32) -> u32 {
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x85eb_ca6b);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0xc2b2_ae35);
    hash ^= hash >> 16;
    hash
}

fn telemetry_phase(monitor_id: &str) -> f64 {
    let id = monitor_id.trim().to_ascii_lowercase();
    f64::from(mix32(fnv1a32(&id))) / 4_294_967_296.0
}

/// When a telemetry monitor is next checked after `after`: at its own moment of its interval, so
/// that the monitors of one schedule are not all checked at once
/// (`TelemetryMonitorSchedule.getNextRunAt`).
pub fn telemetry_next_run_at(
    monitor_id: &str,
    monitoring_interval: Option<&str>,
    after: DateTime<Utc>,
) -> DateTime<Utc> {
    let own = monitoring_interval.and_then(|interval| {
        let (_, schedule) = read(interval, after)?;
        let monday = NaiveDate::from_ymd_opt(2026, 1, 5)?.and_time(NaiveTime::MIN);
        let shortest = schedule.gaps(monday.and_utc(), 7)?.into_iter().min()?;
        (shortest >= MINUTE).then_some((schedule, shortest.min(MINUTE * 5)))
    });
    let every_minute = || Some((CronExpression::parse("* * * * *").ok()?, MINUTE));
    let (schedule, spread) = own.or_else(every_minute).unzip();
    let spread_ms = spread.unwrap_or(MINUTE).num_milliseconds() as f64;
    let moment = Duration::milliseconds((telemetry_phase(monitor_id) * spread_ms).floor() as i64);
    let from = after - moment;
    schedule
        .and_then(|schedule| schedule.next_after(from))
        .unwrap_or_else(|| from + MINUTE)
        + moment
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interval_is_the_longest_gap_between_its_next_runs() {
        let now = Utc::now();
        assert_eq!(interval_in_ms("* * * * *", now), Some(60_000));
        assert_eq!(interval_in_ms("*/5 * * * *", now), Some(300_000));
        // Twice an hour, unevenly: the longer gap.
        assert_eq!(interval_in_ms("0,10 * * * *", now), Some(50 * 60_000));
        assert_eq!(interval_in_ms("not a cadence", now), None);
    }

    /// Every interval of the Dashboard's list, and those the API reads from words.
    #[test]
    fn the_probes_checks_of_an_interval_are_spread_over_it_and_stay_as_far_apart() {
        let monday = DateTime::UNIX_EPOCH + Duration::days(20_458);
        let (hour, day) = (60, 24 * 60);
        for (interval, minutes, own_minutes) in [
            ("* * * * *", 1, 1),
            ("*/2 * * * *", 2, 2),
            ("*/5 * * * *", 5, 5),
            ("every 10 minutes", 10, 10),
            ("*/12 * * * *", 12, 12),
            ("*/15 * * * *", 15, 15),
            ("*/20 * * * *", 20, 20),
            ("*/30 * * * *", 30, 30),
            ("0 * * * *", hour, 60),
            ("2h", 2 * hour, 60),
            ("0 */12 * * *", 12 * hour, 60),
            ("0 0 * * *", day, 60),
            ("0 0 * * 0", 7 * day, 60),
        ] {
            // In the middle of an hour, as somebody makes the monitor.
            let now = monday + Duration::seconds(9 * 3_600 + 22 * 60 + 7);
            let checks = next_probe_checks_after(interval, now).unwrap_or_default();
            assert_eq!(checks.len(), own_minutes, "{interval}");
            let last = checks.iter().map(|check| *check - now).max();
            assert!(last <= Some(Duration::minutes(minutes)), "{interval}");
            for (minute, check) in checks.into_iter().enumerate() {
                // Its own number of minutes after a run of its cron.
                let run = check - Duration::minutes(minute as i64);
                let next_run = next_check_after(interval, run - Duration::seconds(1));
                assert_eq!(next_run, Some(run), "{interval}, {minute}");
                // Whether a probe got to it at once or almost a whole interval late.
                for late in [0, minutes * 60 - 1] {
                    let done = check + Duration::seconds(late);
                    let next = next_probe_checks_after(interval, done)
                        .and_then(|checks| checks.get(minute).copied());
                    let expected = Some(check + Duration::minutes(minutes));
                    assert_eq!(next, expected, "{interval}, {minute}, {late}");
                }
            }
        }
    }

    /// Every cadence in words says only how often, and the Dashboard words the schedule of each as
    /// that alone: such a monitor is not checked at the times its cron names.
    #[test]
    fn the_dashboard_lists_the_schedules_that_say_only_how_often() {
        let minutes = (2..=60).map(|minutes| format!("every {minutes} minutes"));
        let hours = (2..=24).map(|hours| format!("every {hours} hours"));
        let cadences = minutes.chain(hours).chain(["every week".to_string()]);
        let crons: Vec<String> = cadences
            .filter_map(|cadence| normalize_interval(&cadence))
            .collect();
        for cron in &crons {
            assert!(how_often(cron).is_some(), "{cron}");
        }

        let dashboard =
            include_str!("../../../../packages/Common/Utils/Monitor/MonitoringIntervalUtil.ts");
        let (_, list) = dashboard
            .split_once("SCHEDULES_THAT_SAY_ONLY_HOW_OFTEN: ReadonlyArray<string> = [")
            .unwrap_or_default();
        let (list, _) = list.split_once(']').unwrap_or_default();
        let listed: Vec<&str> = list.split('"').skip(1).step_by(2).collect();
        assert_eq!(listed, crons);
    }

    #[test]
    fn a_schedule_that_says_when_is_checked_then() {
        let now = DateTime::UNIX_EPOCH + Duration::seconds(20_458 * 86_400 + 11 * 3_600 + 61);
        for written_out in [
            "0,15,30,45 * * * *",
            "0 0-23 * * *",
            "0 0 * * 0-6",
            "30 * * * *",
            "0 9 * * *",
            "0 9 * * 1",
            "0 0 1 * *",
            "*/15 9-17 * * 1-5",
            // Neither is as regular as it reads: an hour is not made of seven minutes.
            "*/7 * * * *",
            "0 */5 * * *",
            "*/30 * * * * *",
        ] {
            let checks = next_probe_checks_after(written_out, now);
            let by_its_cron = next_check_after(written_out, now).map(|check| vec![check]);
            assert!(by_its_cron.is_some(), "{written_out}");
            assert_eq!(checks, by_its_cron, "{written_out}");
        }
        assert_eq!(next_probe_checks_after("whenever", now), None);
    }

    /// Its last four digits, by how many minutes there are: another rule would have every monitor
    /// checked at another minute after an upgrade.
    #[test]
    fn a_monitor_keeps_its_own_minute() {
        let ten = DateTime::UNIX_EPOCH + Duration::hours(20_458 * 24 + 10);
        for (id, of_five, of_fifteen, of_an_hour) in [
            (0x0000_u128, 0, 0, 0),
            (0x0001, 1, 1, 1),
            (0x000e, 4, 14, 14),
            (0x000f, 0, 0, 15),
            (0x1234, 0, 10, 40),
            (0xffff, 0, 0, 15),
            (0xffff_0000, 0, 0, 0),
        ] {
            let id = Uuid::from_u128(0x6f1c_40a2_9d3b_4c55_8e0f_0000_0000_0000 | id);
            for (interval, minutes, own) in [
                ("*/5 * * * *", 5, of_five),
                ("*/15 * * * *", 15, of_fifteen),
                ("0 * * * *", 60, of_an_hour),
            ] {
                let first = ten + Duration::minutes(own);
                let just_before = first - Duration::seconds(1);
                let next = next_probe_check_after(id, interval, just_before);
                assert_eq!(next, Some(first), "{id}, {interval}");
                let second = Some(first + Duration::minutes(minutes));
                let next = next_probe_check_after(id, interval, first);
                assert_eq!(next, second, "{id}, {interval}");
            }
            let hand_written = next_probe_check_after(id, "0 9 * * *", ten);
            assert_eq!(hand_written, Some(ten + Duration::hours(23)));
        }
    }

    #[test]
    fn reads_cadences_as_node_does() {
        let cases: [(&str, Option<&str>); 26] = [
            ("*/5 * * * *", Some("*/5 * * * *")),
            ("  */5   * * * * ", Some("*/5 * * * *")),
            ("Every 5 minutes", Some("*/5 * * * *")),
            ("\"Every day at 9:00 AM.\"", Some("0 9 * * *")),
            ("every-2-hours", Some("0 */2 * * *")),
            ("hourly", Some("0 * * * *")),
            ("every minute", Some("* * * * *")),
            ("every 1 minute", Some("* * * * *")),
            ("1 hour", Some("0 * * * *")),
            ("5m", Some("*/5 * * * *")),
            ("every 60 minutes", Some("0 * * * *")),
            ("24 hours", Some("0 0 * * *")),
            ("every ten minutes", Some("*/10 * * * *")),
            ("a day", Some("0 0 * * *")),
            ("1 week", Some("0 0 * * 0")),
            ("every 7 minutes", None),
            ("every 5 hours", None),
            ("2 days", None),
            ("2 weeks", None),
            ("minute", None),
            ("every zero minutes", None),
            ("0 minutes", None),
            ("Five Minutes Please", None),
            ("every 5 fortnights", None),
            ("   ", None),
            ("every 99999999999 minutes", None),
        ];
        for (input, expected) in cases {
            assert_eq!(normalize_interval(input).as_deref(), expected, "{input}");
        }
    }

    #[test]
    fn duration_grammar_refuses_what_its_pattern_refuses() {
        assert_eq!(from_duration_grammar("5"), None);
        assert_eq!(from_duration_grammar("5 5 minutes"), None);
        assert_eq!(from_duration_grammar("fïve minutes"), None);
        assert_eq!(from_duration_grammar("five 5"), None);
        assert_eq!(from_duration_grammar("every five"), None);
    }

    /// The moments Node gave to four monitors: a hash of the monitor's id, so that it is checked at
    /// the same one by every server and after every upgrade.
    #[test]
    fn a_telemetry_monitor_is_checked_at_its_own_moment_of_its_interval() {
        let midnight = DateTime::UNIX_EPOCH + Duration::days(20_000);
        for (id, of_minute, of_five_minutes) in [
            ("00000000-0000-4000-8000-000000000000", 21_855, 109_275),
            ("00000000-0000-4000-8000-000000000001", 20_461, 102_306),
            ("00000000-0000-4000-8000-000000000002", 31_800, 159_004),
            ("00000000-0000-4000-8000-000000000003", 49_280, 246_402),
        ] {
            for (interval, own_moment, minutes) in [
                (None, of_minute, 1),
                (Some("* * * * *"), of_minute, 1),
                // Every minute is the fastest there is, and what an interval nobody can read means.
                (Some("*/30 * * * * *"), of_minute, 1),
                (Some("whenever"), of_minute, 1),
                (Some("5m"), of_five_minutes, 5),
                // Five minutes after its interval begins at the latest.
                (Some("0 * * * *"), of_five_minutes, 60),
                (Some("0 0 * * *"), of_five_minutes, 24 * 60),
            ] {
                let check_after = |time| telemetry_next_run_at(id, interval, time);
                let first = midnight + Duration::milliseconds(own_moment);
                assert_eq!(check_after(midnight), first, "{interval:?}");
                let second = first + Duration::minutes(minutes);
                assert_eq!(check_after(first), second, "{interval:?}");
                let just_before = first - Duration::milliseconds(1);
                assert_eq!(check_after(just_before), first, "{interval:?}");
            }
        }
    }
}
