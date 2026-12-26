//! The optics (SFP, SFP+, QSFP) in the ports of a network device: what is kept of each from poll to
//! poll, and how healthy it is. The device's page, the criteria and OneUptime AI all read this one
//! record, so that they agree (`TransceiverHealthUtil.ts`).

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, SecondsFormat, Utc};
use ou_config::js;
use ou_kubernetes::js_builtins::math_round;
use ou_network_events::device_text::{is_same_name, readable_name};
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

/// For how many polls in a row an optic has to be missing before an alert says so: a switch that
/// answers empty once pages nobody. The device's page says it from the first poll on.
pub const TRANSCEIVER_MISSING_CONFIRMATION_POLLS: u64 = 2;
/// The days before today whose best one the received light is compared with.
pub const RX_POWER_HISTORY_DAYS: i64 = 30;
/// The most optics kept of one device, far above any real switch.
const MAX_OPTICS: usize = 1024;

/// Something an optic measures.
#[derive(Debug, PartialEq)]
pub(crate) struct ReadingKind {
    /// Its key in the measurements, and in the criteria that name it.
    pub(crate) key: &'static str,
    pub(crate) title: &'static str,
    pub(crate) unit: &'static str,
    pub(crate) decimals: u32,
}

const fn kind(
    key: &'static str,
    title: &'static str,
    unit: &'static str,
    decimals: u32,
) -> ReadingKind {
    ReadingKind {
        key,
        title,
        unit,
        decimals,
    }
}

/// The light a port receives: what tells of a dying link.
pub(crate) static RX_POWER: ReadingKind = kind("rxPower", "RX Power", "dBm", 2);

/// The most telling first.
static READING_KINDS: [&ReadingKind; 5] = [
    &RX_POWER,
    &kind("txPower", "TX Power", "dBm", 2),
    &kind("temperature", "Temperature", "°C", 1),
    &kind("voltage", "Supply Voltage", "V", 2),
    &kind("biasCurrent", "Bias Current", "mA", 2),
];

impl ReadingKind {
    /// The one a criteria names.
    pub(crate) fn of_key(key: &str) -> Option<&'static Self> {
        READING_KINDS.into_iter().find(|kind| kind.key == key)
    }
}

/// What a switch flags about an optic outright, beside its readings.
const FAULTS: [(&str, &str); 2] = [
    ("rxLossOfSignal", "Loss of signal on receive"),
    ("txFault", "Transmitter fault"),
];

/// A number to so many decimals, a half up as in JavaScript, and never "-0".
fn rounded(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    math_round(value * factor) / factor + 0.0
}

/// The limits a switch reports for a reading of an optic.
#[derive(Debug, Clone, Copy, Default)]
struct Limits {
    low_alarm: Option<f64>,
    low_warning: Option<f64>,
    high_warning: Option<f64>,
    high_alarm: Option<f64>,
}

impl Limits {
    /// Those that say something. Some switches fill the limits they do not know with zeros (HPE
    /// Comware), or put a low one above the high one: taken as they are, every optic in them would
    /// be in alarm.
    fn of(measurement: &Value) -> Self {
        let given = measurement.get("thresholds").unwrap_or(measurement);
        let limit = |name: &str| given.get(name).and_then(Value::as_f64);
        let in_order = |low: Option<f64>, high: Option<f64>| match (low, high) {
            (Some(low), Some(high)) if low >= high => (None, None),
            given => given,
        };
        let (low_alarm, high_alarm) = (limit("lowAlarm"), limit("highAlarm"));
        let (low_warning, high_warning) = (limit("lowWarning"), limit("highWarning"));

        let known = [low_alarm, low_warning, high_warning, high_alarm];
        let known: Vec<f64> = known.into_iter().flatten().collect();
        if known.len() > 1 && known.windows(2).all(|pair| pair[0] == pair[1]) {
            return Self::default();
        }
        let (low_alarm, high_alarm) = in_order(low_alarm, high_alarm);
        let (low_warning, high_warning) = in_order(low_warning, high_warning);
        Self {
            low_alarm,
            low_warning,
            high_warning,
            high_alarm,
        }
    }

    /// Whether there is one to judge a reading by.
    fn any(self) -> bool {
        self.low_alarm
            .or(self.low_warning)
            .or(self.high_warning)
            .or(self.high_alarm)
            .is_some()
    }

    /// The limit a reading is at or past, an alarm before a warning.
    fn crossed_by(self, value: f64) -> Option<CrossedLimit> {
        let crossed = |limit: Option<f64>, is_high: bool, is_alarm: bool| {
            let limit = limit?;
            let is_past = if is_high {
                value >= limit
            } else {
                value <= limit
            };
            is_past.then_some(CrossedLimit {
                limit,
                is_high,
                is_alarm,
            })
        };
        crossed(self.high_alarm, true, true)
            .or_else(|| crossed(self.low_alarm, false, true))
            .or_else(|| crossed(self.high_warning, true, false))
            .or_else(|| crossed(self.low_warning, false, false))
    }
}

/// A limit that a reading is at or past.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CrossedLimit {
    pub(crate) limit: f64,
    pub(crate) is_high: bool,
    pub(crate) is_alarm: bool,
}

/// One reading of an optic. One with several lanes has one of each.
#[derive(Debug)]
pub(crate) struct OpticReading<'a> {
    pub(crate) kind: &'static ReadingKind,
    pub(crate) value: f64,
    pub(crate) lane: Option<&'a Value>,
    pub(crate) crossed: Option<CrossedLimit>,
    has_limits: bool,
}

/// Every reading of an optic, judged by the limits of its switch.
pub(crate) fn readings_of(optic: &Map<String, Value>) -> impl Iterator<Item = OpticReading<'_>> {
    let measurements = optic.get("measurements");
    READING_KINDS.into_iter().flat_map(move |kind| {
        let measurement = measurements.and_then(|all| all.get(kind.key));
        let limits = measurement.map(Limits::of).unwrap_or_default();
        let readings = measurement
            .and_then(|one| one.get("readings"))
            .and_then(Value::as_array);
        readings.into_iter().flatten().filter_map(move |reading| {
            let value = reading.get("value").and_then(Value::as_f64)?;
            Some(OpticReading {
                kind,
                value,
                lane: reading.get("lane").filter(|lane| !lane.is_null()),
                crossed: limits.crossed_by(value),
                has_limits: limits.any(),
            })
        })
    })
}

/// What the switch flags about the optic: what it is called on record, and in words.
pub(crate) fn faults_of(
    optic: &Map<String, Value>,
) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
    let flagged = optic.get("faults").and_then(Value::as_array);
    flagged.into_iter().flatten().filter_map(|fault| {
        let fault = fault.as_str()?;
        FAULTS.into_iter().find(|(name, _)| *name == fault)
    })
}

/// How healthy an optic is that is in its port. In a port that is switched off nothing is judged:
/// its laser is off by design.
pub fn classify_transceiver_health(
    optic: &Map<String, Value>,
    admin_up: Option<bool>,
) -> &'static str {
    if admin_up == Some(false) {
        return "portDisabled";
    }
    if faults_of(optic).next().is_some() {
        return "alarm";
    }
    let mut health = "notJudged";
    for reading in readings_of(optic).filter(|reading| reading.has_limits) {
        match reading.crossed {
            Some(crossed) if crossed.is_alarm => return "alarm",
            Some(_) => health = "warning",
            None if health == "notJudged" => health = "healthy",
            None => {}
        }
    }
    health
}

/// The received light of the weakest lane: the one that takes the link down when it goes dark.
fn lowest_rx_power_dbm(optic: &Map<String, Value>) -> Option<f64> {
    readings_of(optic)
        .filter(|reading| reading.kind == &RX_POWER)
        .map(|reading| reading.value)
        .reduce(f64::min)
}

/// What the record of an optic says, when it says something.
pub(crate) fn text_of<'a>(optic: &'a Map<String, Value>, field: &str) -> Option<&'a str> {
    let text = optic.get(field).and_then(Value::as_str);
    text.filter(|text| !text.is_empty())
}

pub(crate) fn is_present(optic: &Map<String, Value>) -> bool {
    optic.get("isPresent") == Some(&Value::Bool(true))
}

/// How many polls in a row the optic is missing.
pub(crate) fn missing_polls(optic: &Map<String, Value>) -> u64 {
    let polls = optic.get("missingPolls").and_then(Value::as_u64);
    polls.unwrap_or(0)
}

/// Whether an optic is missing for so long that alerts say so.
pub(crate) fn is_confirmed_missing(optic: &Map<String, Value>) -> bool {
    !is_present(optic) && missing_polls(optic) >= TRANSCEIVER_MISSING_CONFIRMATION_POLLS
}

/// The received light of an optic, next to its best day of the last weeks.
#[derive(Debug)]
pub(crate) struct LostLight {
    pub(crate) now_dbm: f64,
    pub(crate) best_dbm: f64,
    pub(crate) best_day: NaiveDate,
    /// Below zero when there is more light than there ever was.
    pub(crate) drop_db: f64,
}

/// How much less light an optic receives than on its best day. Today is no day to compare with, so
/// that a drop of today shows in full at once; and it is the best day rather than the average, so
/// that one that slides for weeks is measured from where it began.
pub(crate) fn lost_light(optic: &Map<String, Value>) -> Option<LostLight> {
    let now_dbm = lowest_rx_power_dbm(optic)?;
    let (first_day, days, _) = parse_rx_power_history(optic.get("rxPowerHistory"))?;
    let (_, before_today) = days.split_last()?;
    let mut best: Option<(f64, NaiveDate)> = None;
    for (day, average) in first_day.iter_days().zip(before_today) {
        let Some(average) = *average else {
            continue;
        };
        if best.is_none_or(|(best, _)| average > best) {
            best = Some((rounded(average, 2), day));
        }
    }
    let (best_dbm, best_day) = best?;
    Some(LostLight {
        now_dbm,
        best_dbm,
        best_day,
        drop_db: rounded(best_dbm - now_dbm, 2),
    })
}

fn parse_rx_power_history(
    prev_history: Option<&Value>,
) -> Option<(NaiveDate, Vec<Option<f64>>, u64)> {
    match prev_history? {
        Value::Object(obj) => {
            let first_day =
                NaiveDate::parse_from_str(obj.get("firstDay")?.as_str()?.trim(), "%Y-%m-%d")
                    .ok()?;
            let arr = obj.get("dailyAverageDbm")?.as_array()?;
            if arr.is_empty() {
                return None;
            }
            let days: Vec<Option<f64>> = arr.iter().map(Value::as_f64).collect();
            let last_day_samples = obj
                .get("lastDaySamples")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            Some((first_day, days, last_day_samples))
        }
        // Legacy array shape `[{ date, avgDbm, sampleCount }]`: migrate cleanly to canonical object.
        Value::Array(arr) => {
            let mut entries: Vec<(NaiveDate, f64, u64)> = Vec::new();
            for item in arr {
                let Some(day) = item.get("date").and_then(Value::as_str) else {
                    continue;
                };
                let Ok(parsed) = NaiveDate::parse_from_str(day.trim(), "%Y-%m-%d") else {
                    continue;
                };
                let average = item
                    .get("avgDbm")
                    .or_else(|| item.get("averageDbm"))
                    .or_else(|| item.get("value"));
                let Some(avg) = average.and_then(Value::as_f64) else {
                    continue;
                };
                let samples = item
                    .get("sampleCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .max(1);
                entries.push((parsed, avg, samples));
            }
            if entries.is_empty() {
                return None;
            }
            entries.sort_by_key(|(d, _, _)| *d);
            // Keep latest entry per date.
            let mut deduped: Vec<(NaiveDate, f64, u64)> = Vec::with_capacity(entries.len());
            for entry in entries {
                if let Some(last) = deduped.last_mut() {
                    if last.0 == entry.0 {
                        *last = entry;
                        continue;
                    }
                }
                deduped.push(entry);
            }
            let first_day = deduped.first()?.0;
            let last_day = deduped.last()?.0;
            let span = (last_day - first_day).num_days();
            if !(0..=3650).contains(&span) {
                let (d, avg, cnt) = *deduped.last()?;
                return Some((d, vec![Some(rounded(avg, 3))], cnt));
            }
            let mut days = vec![None; (span as usize) + 1];
            for (d, avg, _) in &deduped {
                let offset = (*d - first_day).num_days() as usize;
                days[offset] = Some(rounded(*avg, 3));
            }
            let last_day_samples = deduped.last()?.2;
            Some((first_day, days, last_day_samples))
        }
        _ => None,
    }
}

/// The history with the received light of this poll in it: a running average for the day, and at
/// most the days it is compared with and the present one.
fn update_rx_power_history(stored: Option<&Value>, rx_dbm: f64, now: DateTime<Utc>) -> Value {
    let today = now.date_naive();
    let value = rounded(rx_dbm, 3);
    let written = |first_day: NaiveDate, days: &[Option<f64>], last_day_samples: u64| {
        json!({
            "firstDay": first_day.to_string(),
            "dailyAverageDbm": days,
            "lastDaySamples": last_day_samples,
        })
    };
    let Some((mut first_day, mut days, mut last_day_samples)) = parse_rx_power_history(stored)
    else {
        return written(today, &[Some(value)], 1);
    };

    let last_day = first_day + ChronoDuration::days((days.len() - 1) as i64);
    let gap = (today - last_day).num_days();
    if gap > RX_POWER_HISTORY_DAYS {
        return written(today, &[Some(value)], 1);
    }
    if gap < 0 {
        // The clock went back.
        return written(first_day, &days, last_day_samples);
    }
    if gap == 0 {
        let so_far = days.pop().flatten().filter(|_| last_day_samples > 0);
        let samples = so_far.map_or(0, |_| last_day_samples);
        let sum = so_far.unwrap_or(0.0) * samples as f64 + value;
        days.push(Some(rounded(sum / (samples + 1) as f64, 3)));
        last_day_samples = samples + 1;
    } else {
        days.extend((1..gap).map(|_| None));
        days.push(Some(value));
        last_day_samples = 1;
    }

    // The days that are too old, and those before the first reading.
    let too_old = days
        .len()
        .saturating_sub(RX_POWER_HISTORY_DAYS as usize + 1);
    let unread = days[too_old..]
        .iter()
        .take_while(|day| day.is_none())
        .count();
    first_day += ChronoDuration::days((too_old + unread) as i64);
    written(first_day, &days[too_old + unread..], last_day_samples)
}

/// A port as a poll walked it.
struct Port<'a> {
    name: Option<&'a str>,
    alias: Option<&'a str>,
    admin_up: Option<bool>,
}

fn port_index(of: &Value) -> Option<i64> {
    of.get("interfaceIndex")?.as_i64()
}

fn ports_walked(response: &Map<String, Value>) -> HashMap<i64, Port<'_>> {
    let ports = response.get("interfaces").and_then(Value::as_array);
    let ports = ports.into_iter().flatten().filter_map(|port| {
        let index = port.get("interfaceIndex").or_else(|| port.get("index"));
        let admin_up = port.get("isAdministrativelyUp").and_then(Value::as_bool);
        let walked = Port {
            name: port.get("name").and_then(Value::as_str),
            alias: port.get("alias").and_then(Value::as_str),
            admin_up: admin_up.or_else(|| {
                let status = port.get("adminStatus")?.as_str()?;
                Some(status.eq_ignore_ascii_case("up"))
            }),
        };
        Some((index?.as_i64()?, walked))
    });
    ports.collect()
}

/// When a poll came in, as the records say it.
fn written(at: DateTime<Utc>) -> Value {
    json!(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// A record with what is known of the optic itself, and of the port it is in.
fn record_of(
    index: i64,
    optic: &Map<String, Value>,
    port: Option<&Port<'_>>,
    before: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let said_before = |field: &str| before?.get(field).cloned();
    let name = port
        .and_then(|port| port.name)
        .filter(|name| !name.is_empty())
        .map(|name| json!(name))
        .or_else(|| said_before("interfaceName"));
    let alias = match port {
        Some(port) => port.alias.map(|alias| json!(alias)),
        None => said_before("interfaceAlias"),
    };
    let of_the_optic = [
        "vendor",
        "partNumber",
        "serialNumber",
        "revision",
        "type",
        "wavelengthNm",
        "source",
    ];
    of_the_optic
        .into_iter()
        .map(|field| (field, optic.get(field).cloned()))
        .chain([
            ("interfaceIndex", Some(json!(index))),
            ("interfaceName", name),
            ("interfaceAlias", alias),
        ])
        .filter_map(|(field, value)| Some((field.to_string(), value?)))
        .collect()
}

/// An optic this poll read.
fn read_now(
    index: i64,
    result: &Map<String, Value>,
    port: Option<&Port<'_>>,
    before: Option<&Map<String, Value>>,
    received_at: DateTime<Utc>,
) -> Value {
    // Another serial number is another optic: its light is compared with its own.
    let same_optic = before.filter(|before| {
        let numbers = (
            text_of(before, "serialNumber"),
            text_of(result, "serialNumber"),
        );
        !matches!(numbers, (Some(before), Some(now)) if before != now)
    });
    let kept = |field: &str| same_optic?.get(field).filter(|value| js::truthy(value));

    let mut optic = record_of(index, result, port, before);
    let faults: Vec<&str> = faults_of(result).map(|(name, _)| name).collect();
    if !faults.is_empty() {
        optic.insert("faults".to_string(), json!(faults));
    }
    let measurements = result.get("measurements").filter(|all| js::truthy(all));
    let measurements = measurements.cloned().unwrap_or_else(|| json!({}));
    optic.insert("measurements".to_string(), measurements);
    let history = kept("rxPowerHistory");
    let history = match lowest_rx_power_dbm(&optic) {
        Some(rx_dbm) => Some(update_rx_power_history(history, rx_dbm, received_at)),
        None => history.cloned(),
    };
    if let Some(history) = history {
        optic.insert("rxPowerHistory".to_string(), history);
    }
    let health = classify_transceiver_health(&optic, port.and_then(|port| port.admin_up));
    let first_seen = kept("firstSeenAt").cloned();
    let first_seen = first_seen.unwrap_or_else(|| written(received_at));
    optic.insert("health".to_string(), json!(health));
    optic.insert("isPresent".to_string(), json!(true));
    optic.insert("firstSeenAt".to_string(), first_seen);
    optic.insert("lastSeenAt".to_string(), written(received_at));
    Value::Object(optic)
}

/// An optic that is gone from a port in use. What was plugged in, and how much light it got, stays
/// on record.
fn missing_now(
    index: i64,
    before: &Map<String, Value>,
    port: &Port<'_>,
    received_at: DateTime<Utc>,
) -> Value {
    let missing_already = Some(before).filter(|before| !is_present(before));
    let since = missing_already
        .and_then(|before| before.get("missingSince"))
        .filter(|since| js::truthy(since))
        .cloned()
        .unwrap_or_else(|| written(received_at));
    let polls = missing_already.map_or(0, missing_polls).min(999_999) + 1;

    let mut optic = record_of(index, before, Some(port), Some(before));
    optic.insert("isPresent".to_string(), json!(false));
    optic.insert("measurements".to_string(), json!({}));
    optic.insert("health".to_string(), json!("notDetected"));
    optic.insert("missingSince".to_string(), since);
    optic.insert("missingPolls".to_string(), json!(polls));
    for field in ["firstSeenAt", "lastSeenAt", "rxPowerHistory"] {
        if let Some(value) = before.get(field) {
            optic.insert(field.to_string(), value.clone());
        }
    }
    Value::Object(optic)
}

/// Optics by the number of their port.
type ByPort<'a> = BTreeMap<i64, &'a Map<String, Value>>;

/// The stored optics by the port that each is in now, and those of which this poll says nothing.
/// A device may number its ports anew when it starts, so the name says which port it is, and the
/// number where no name does: the poll may have read an optic, and not the names of the ports. A
/// port with the number of another name is that port renamed when an optic was read in it.
fn by_port_now<'a>(
    stored: &[(i64, &'a Map<String, Value>)],
    ports: &HashMap<i64, Port<'_>>,
    read: &ByPort<'_>,
) -> (ByPort<'a>, ByPort<'a>) {
    let mut named: HashMap<Cow<'_, str>, Option<i64>> = HashMap::new();
    for (index, port) in ports {
        if let Some(name) = port.name.filter(|name| !name.is_empty()) {
            let of_the_name = named.entry(readable_name(name));
            of_the_name
                .and_modify(|port| *port = None)
                .or_insert(Some(*index));
        }
    }
    let with_its_name = |optic| *named.get(&readable_name(text_of(optic, "interfaceName")?))?;

    let (mut walked, mut not_walked) = (ByPort::new(), ByPort::new());
    for &(_, optic) in stored {
        if let Some(index) = with_its_name(optic) {
            walked.entry(index).or_insert(optic);
        }
    }
    for &(number, optic) in stored {
        if with_its_name(optic).is_some() {
            continue;
        }
        let is_unnamed_or_same = |port: &Port<'_>| {
            let name = port.name.filter(|name| !name.is_empty());
            let known = name.zip(text_of(optic, "interfaceName"));
            known.is_none_or(|(now, before)| is_same_name(now, before))
        };
        let is_that_port =
            read.contains_key(&number) || ports.get(&number).is_some_and(is_unnamed_or_same);
        let optics = if is_that_port {
            &mut walked
        } else {
            &mut not_walked
        };
        optics.entry(number).or_insert(optic);
    }
    (walked, not_walked)
}

/// The optics of this poll folded into the stored ones, or `None` to leave those as they are.
fn merged_optics(
    response: &Map<String, Value>,
    results: &[Value],
    stored: &[Value],
    received_at: DateTime<Utc>,
) -> Option<Vec<Value>> {
    let stored: Vec<(i64, &Map<String, Value>)> = stored
        .iter()
        .filter_map(|optic| Some((port_index(optic)?, optic.as_object()?)))
        .collect();
    // An answer with nothing in it, which names no table it was read from: one that failed, and not
    // every optic of the switch pulled at once.
    let names_its_table = response.get("transceiverSource").is_some_and(js::truthy);
    if results.is_empty() && !names_its_table && stored.iter().any(|(_, optic)| is_present(optic)) {
        return None;
    }

    let ports = ports_walked(response);
    let mut read = ByPort::new();
    for result in results {
        if let Some((index, result)) = port_index(result).zip(result.as_object()) {
            read.entry(index).or_insert(result);
        }
    }
    let (walked, not_walked) = by_port_now(&stored, &ports, &read);
    let mut merged: BTreeMap<i64, Value> = BTreeMap::new();
    for (index, result) in &read {
        let before = walked.get(index).copied();
        let optic = read_now(*index, result, ports.get(index), before, received_at);
        merged.insert(*index, optic);
    }
    for (index, before) in walked {
        let Some(port) = ports.get(&index).filter(|_| !merged.contains_key(&index)) else {
            continue;
        };
        // Taking an optic out of a port that is switched off is no fault. It is forgotten.
        if port.admin_up != Some(false) {
            merged.insert(index, missing_now(index, before, port, received_at));
        }
    }
    // Nothing new is known of an optic in a port that was not walked.
    for (index, before) in not_walked {
        merged
            .entry(index)
            .or_insert_with(|| Value::Object(before.clone()));
    }
    if merged.is_empty() && stored.is_empty() {
        return None;
    }
    Some(merged.into_values().take(MAX_OPTICS).collect())
}

/// Folds the optics a poll read into those that are stored, puts what the criteria judge into
/// `transceivers` of the response, and returns what to store: `None` leaves the stored ones alone
/// (`NetworkDeviceWalkUtil.applyTransceivers`).
///
/// The criteria judge the stored optics when a poll tried to read them and could not, so that an
/// open alert does not resolve and come back. When it did not try, or the device does not answer,
/// it says nothing of the optics, and they judge none.
pub fn merge_transceiver_snapshot(
    snmp_response: &mut Value,
    stored: Option<&Value>,
    received_at: DateTime<Utc>,
) -> Option<Value> {
    let response = snmp_response.as_object_mut()?;
    // The server judges optics, and no probe does.
    response.remove("transceivers");
    if response.get("isOnline") == Some(&Value::Bool(false)) {
        return None;
    }
    let stored: &[Value] = stored
        .and_then(Value::as_array)
        .map_or(&[], |optics| optics.as_slice());
    let results = response.get("transceiverResults").and_then(Value::as_array);
    let merged = results.and_then(|results| merged_optics(response, results, stored, received_at));

    let walk_failed = response
        .get("transceiverWalkFailure")
        .is_some_and(js::truthy);
    if merged.is_some() || results.is_some() || walk_failed {
        let judged = merged.clone().unwrap_or_else(|| stored.to_vec());
        response.insert("transceivers".to_string(), Value::Array(judged));
    }
    merged.map(Value::Array)
}
