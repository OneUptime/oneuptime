//! Optics whose readings are sensors: in the standard table (RFC 3433), in Cisco's twin of it,
//! and in the standard one with Arista's limits beside it.
//!
//! A sensor sits in the tree of the device's parts (`entPhysicalTable`), inside an optic or
//! inside one of its lanes. Which port an optic is in follows from the table that maps parts to
//! ports, or else from what the parts are called.

use super::units::*;
use super::*;

const PARTS: &str = "1.3.6.1.2.1.47.1.1.1";
const DESCRIPTION: u32 = 2;
const INSIDE: u32 = 4;
const CLASS: u32 = 5;
const NAME: u32 = 7;
const REVISION: u32 = 8;
const SERIAL_NUMBER: u32 = 11;
const MAKER: u32 = 12;
const MODEL: u32 = 13;

/// `entPhysicalClass`: other, unknown, container, module and port. Makers make an optic one of
/// these, and nobody a fan or a power supply.
const CLASSES_OF_OPTICS: [i64; 5] = [1, 2, 5, 9, PORT];
const CHASSIS: i64 = 3;
const PORT: i64 = 10;
const STACK: i64 = 11;

const PORTS_OF_PARTS: &str = "1.3.6.1.2.1.47.1.3.2";

const TYPE: u32 = 1;
const SCALE: u32 = 2;
const PRECISION: u32 = 3;
const VALUE: u32 = 4;
const STATUS: u32 = 5;

const VOLTS: i64 = 4;
const AMPERES: i64 = 5;
const WATTS: i64 = 6;
const CELSIUS: i64 = 8;
const CISCOS_DBM: i64 = 14;

const MAX_SENSORS: usize = 4096;
const MAX_PARTS: usize = 8192;
const MAX_LIMITS: usize = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SensorTable {
    Standard,
    Cisco,
    Arista,
}

impl SensorTable {
    pub(super) const fn source(self) -> &'static str {
        match self {
            Self::Standard => "ENTITY-SENSOR-MIB",
            Self::Cisco => "CISCO-ENTITY-SENSOR-MIB",
            Self::Arista => "ARISTA-ENTITY-SENSOR-MIB",
        }
    }

    const fn table(self) -> &'static str {
        match self {
            Self::Cisco => "1.3.6.1.4.1.9.9.91.1.1.1",
            Self::Standard | Self::Arista => "1.3.6.1.2.1.99.1.1",
        }
    }

    /// The table of the limits and its columns.
    const fn limits(self) -> Option<(&'static str, &'static [u32])> {
        match self {
            Self::Standard => None,
            Self::Cisco => Some(("1.3.6.1.4.1.9.9.91.1.2.1", &[2, 3, 4])),
            Self::Arista => Some(("1.3.6.1.4.1.30065.3.12.1.1", &[1, 2, 3, 4])),
        }
    }

    /// Whether an optic has sensors of this type.
    fn is_of_optics(self, sensor_type: Option<i64>) -> bool {
        match sensor_type {
            Some(VOLTS | AMPERES | WATTS | CELSIUS) => true,
            Some(CISCOS_DBM) => self == Self::Cisco,
            _ => false,
        }
    }

    fn limits_of(self, sensor: u32, measure: Measure, limits: &Rows) -> SnmpTransceiverThresholds {
        match self {
            Self::Standard => SnmpTransceiverThresholds::default(),
            Self::Cisco => ciscos_limits(sensor, measure, limits),
            Self::Arista => {
                let row = limits.get(&[sensor]);
                let limit = |column| measure.shown(row?.number(column)?);
                SnmpTransceiverThresholds {
                    low_warning: limit(1),
                    low_alarm: limit(2),
                    high_warning: limit(3),
                    high_alarm: limit(4),
                }
            }
        }
    }
}

/// Cisco has a row for each limit, with how bad it is and on which side.
fn ciscos_limits(sensor: u32, measure: Measure, limits: &Rows) -> SnmpTransceiverThresholds {
    let mut found = SnmpTransceiverThresholds::default();
    for (_, row) in limits.under(sensor) {
        let (Some(severity), Some(relation)) = (row.number(2), row.number(3)) else {
            continue;
        };
        let Some(value) = row.number(4).and_then(|raw| measure.shown(raw)) else {
            continue;
        };
        let (limit, is_low) = match (severity, relation) {
            (10, 1 | 2) => (&mut found.low_warning, true),
            (10, 3 | 4) => (&mut found.high_warning, false),
            (20 | 30, 1 | 2) => (&mut found.low_alarm, true),
            (20 | 30, 3 | 4) => (&mut found.high_alarm, false),
            _ => continue,
        };
        // Past the first of several limits on one side it is an alarm already.
        *limit = Some(match *limit {
            Some(other) if is_low => other.max(value),
            Some(other) => other.min(value),
            None => value,
        });
    }
    found
}

/// How a sensor counts.
#[derive(Debug, Clone, Copy)]
struct Measure {
    sensor_type: i64,
    /// The power of ten that its numbers are multiplied by.
    exponent: i32,
}

impl Measure {
    fn of(sensor: &Row) -> Option<Self> {
        let within = |column, range: std::ops::RangeInclusive<i64>| {
            let number = sensor
                .number(column)
                .filter(|number| range.contains(number))?;
            i32::try_from(number).ok()
        };
        // Units are scale 9, and each step is a factor of a thousand.
        let scale = within(SCALE, 1..=17).unwrap_or(9);
        let precision = within(PRECISION, 1..=9).unwrap_or(0);
        Some(Self {
            sensor_type: sensor.number(TYPE)?,
            exponent: 3 * (scale - 9) - precision,
        })
    }

    /// A number of the sensor as it is shown, unless it stands for none.
    fn shown(self, raw: i64) -> Option<f64> {
        let raw = known(raw)?;
        // Dividing by a whole power of ten is exact where a factor of 0.1 is not.
        let value = if self.exponent < 0 {
            raw / 10_f64.powi(-self.exponent)
        } else {
            raw * 10_f64.powi(self.exponent)
        };
        match self.sensor_type {
            CELSIUS => Some(round_to(value, 2)),
            VOLTS => Some(round_to(value, 3)),
            AMPERES => Some(round_to(value * 1000.0, 3)),
            WATTS => Some(dbm_of_milliwatts(value * 1000.0)),
            CISCOS_DBM => Some(dbm(value)),
            _ => None,
        }
    }
}

#[derive(Debug)]
struct Sensor {
    index: RowIndex,
    kind: &'static str,
    lane: Option<u32>,
    measure: Measure,
    limits: Option<SnmpTransceiverThresholds>,
}

/// An optic as it is until somebody swaps it.
#[derive(Debug, Default)]
pub(super) struct Optic {
    /// What it says of itself.
    known: SnmpTransceiverResult,
    sensors: Vec<Sensor>,
    /// The ports that it is mapped to, the likeliest first.
    ports: Vec<u32>,
    /// What may name its port, for a device that maps none.
    texts: Vec<String>,
}

impl Optic {
    /// The optic with these readings, when it is in a port of the device.
    fn read(&self, values: &Rows, ports: &PortNames) -> Option<SnmpTransceiverResult> {
        let mapped = self.ports.iter().copied().find(|port| ports.has(*port));
        let named = || self.texts.iter().find_map(|text| ports.named_in(text));
        let mut optic = SnmpTransceiverResult {
            interface_index: mapped.or_else(named)?,
            ..self.known.clone()
        };
        for sensor in &self.sensors {
            // A sensor that cannot be read at the moment says so. It is not at zero.
            let row = values.get(&sensor.index);
            let row = row.filter(|row| row.number(STATUS).is_none_or(|status| status == 1));
            let raw = row.and_then(|row| row.number(VALUE));
            let Some(value) = raw.and_then(|raw| sensor.measure.shown(raw)) else {
                continue;
            };
            let measurement = optic.measurements.entry(sensor.kind.to_string());
            let measurement = measurement.or_default();
            let lane = sensor.lane;
            measurement
                .readings
                .push(SnmpTransceiverReading { value, lane });
            if measurement.thresholds.is_none() {
                measurement.thresholds.clone_from(&sensor.limits);
            }
        }
        for measurement in optic.measurements.values_mut() {
            measurement.readings.sort_by_key(|reading| reading.lane);
            // An optic with one lane has none to name, whatever number the device gives it.
            if let [only] = &mut measurement.readings[..] {
                only.lane = None;
            }
        }
        Some(optic)
    }
}

/// The parts of a device.
struct Parts<'a> {
    rows: &'a Rows,
    /// The ports inside each part. The lanes of an optic are none.
    ports_in: BTreeMap<u32, Vec<u32>>,
}

impl<'a> Parts<'a> {
    fn of(rows: &'a Rows) -> Self {
        let mut ports_in: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for (index, part) in rows.iter() {
            let is_port = part.number(CLASS) == Some(PORT) && !is_lane(part);
            if let (true, [index], Some(inside)) = (is_port, &index[..], inside(part)) {
                ports_in.entry(inside).or_default().push(*index);
            }
        }
        Self { rows, ports_in }
    }

    fn get(&self, index: u32) -> Option<&'a Row> {
        self.rows.get(&[index])
    }

    /// The part that a sensor belongs to, which is the nearest one around it that is no lane,
    /// and the lane.
    fn owner_of(&self, sensor: u32) -> Option<(u32, &'a Row, Option<u32>)> {
        let sensor = self.get(sensor)?;
        let mut lane = lane_in(&words_of(sensor));
        let mut around = inside(sensor)?;
        for _ in 0..8 {
            let part = self.get(around)?;
            if !is_lane(part) {
                let is_device = matches!(part.number(CLASS), Some(CHASSIS | STACK));
                return (!is_device).then_some((around, part, lane));
            }
            lane = lane.or_else(|| lane_in(&words_of(part)));
            around = inside(part)?;
        }
        None
    }

    /// Whether a part is an optic. A card for optics holds many ports, often has a sensor of its
    /// own and can have "SFP" in its name: it is one only when it measures light as well, as a
    /// module does whose cage is split into several ports.
    fn is_optic(&self, index: u32, part: &Row, measures_light: bool) -> bool {
        let class = part.number(CLASS);
        let has_class = class.is_none_or(|class| CLASSES_OF_OPTICS.contains(&class));
        let is_named = names_an_optic(&format!(
            "{} {}",
            words_of(part),
            part.text(MODEL).unwrap_or_default()
        ));
        let ports = self.ports_in.get(&index).map_or(0, Vec::len);
        has_class
            && if ports > 1 {
                measures_light && is_named
            } else {
                measures_light || is_named
            }
    }

    fn optic(&self, index: u32, part: &Row, ports_of_parts: &BTreeMap<u32, u32>) -> Optic {
        let port_of = |part: &u32| ports_of_parts.get(part).copied();
        let ports_inside = self.ports_in.get(&index).into_iter().flatten();
        let mut ports_inside: Vec<u32> = ports_inside.filter_map(port_of).collect();
        ports_inside.sort_unstable();
        let around = inside(part).and_then(|around| Some((around, self.get(around)?)));
        let around = around.filter(|(_, part)| part.number(CLASS) == Some(PORT));
        let port_around = around.and_then(|(index, _)| port_of(&index));

        let (name, description) = (part.text(NAME), part.text(DESCRIPTION));
        let says_what_it_is = |text: &String| Some(text) != name.as_ref() && !is_label(text);
        let texts = [name.clone(), description.clone()];
        let name_around = around.and_then(|(_, part)| part.text(NAME));
        Optic {
            known: SnmpTransceiverResult {
                vendor: part.text(MAKER),
                part_number: part.text(MODEL),
                serial_number: part.text(SERIAL_NUMBER),
                revision: part.text(REVISION),
                transceiver_type: description.filter(says_what_it_is),
                ..SnmpTransceiverResult::default()
            },
            sensors: Vec::new(),
            ports: port_of(&index)
                .into_iter()
                .chain(ports_inside)
                .chain(port_around)
                .collect(),
            texts: texts.into_iter().chain([name_around]).flatten().collect(),
        }
    }
}

fn inside(part: &Row) -> Option<u32> {
    let index = u32::try_from(part.number(INSIDE)?).ok()?;
    (index > 0).then_some(index)
}

/// The name and the description of a part, in lower case.
fn words_of(part: &Row) -> String {
    let words = [part.text(NAME), part.text(DESCRIPTION)];
    let words: Vec<String> = words.into_iter().flatten().collect();
    words.join(" ").to_ascii_lowercase()
}

const fn is_in_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// What follows `start` in a text, wherever a word begins with it.
fn after<'a>(text: &'a str, start: &'static str) -> impl Iterator<Item = &'a str> {
    text.match_indices(start)
        .filter(move |(at, _)| !text[..*at].ends_with(is_in_word))
        .map(move |(at, _)| &text[at + start.len()..])
}

/// The number in "lane 2".
fn lane_in(words: &str) -> Option<u32> {
    after(words, "lane").find_map(|rest| {
        let rest = rest.trim_start();
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let (number, rest) = rest.split_at(end);
        number
            .parse()
            .ok()
            .filter(|_| !rest.starts_with(is_in_word))
    })
}

fn is_lane(part: &Row) -> bool {
    let is_named_lane = |column| {
        let text = part.text(column).unwrap_or_default();
        lane_in(&text.to_ascii_lowercase()).is_some()
    };
    is_named_lane(NAME) || is_named_lane(DESCRIPTION)
}

/// Whether a text names a form of optics, or the Ethernet that one is for ("10GBASE-LR").
fn names_an_optic(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    let begins = [
        "sfp",
        "xfp",
        "qsfp",
        "osfp",
        "cfp",
        "gbic",
        "xcvr",
        "transceiver",
    ];
    let ends = ["sfp", "xfp", "gbic"];
    let is_ethernet = |(at, base): (usize, &str)| {
        let (before, after) = (&text[..at], &text[at + base.len()..]);
        let speed = before.strip_suffix(['g', 'm']).unwrap_or(before);
        let before = speed.trim_end_matches(|c: char| c.is_ascii_digit());
        let after = after.strip_prefix('-').unwrap_or(after);
        before.len() < speed.len()
            && !before.ends_with(is_in_word)
            && after.starts_with(|c: char| c.is_ascii_lowercase())
    };
    let mut words = text.split(|c| !is_in_word(c));
    begins
        .into_iter()
        .any(|start| after(&text, start).next().is_some())
        || words.any(|word| ends.iter().any(|end| word.ends_with(end)))
        || text.match_indices("base").any(is_ethernet)
}

/// Whether a description says no more than that this is an optic, and for which port.
fn is_label(description: &str) -> bool {
    let description = description.to_ascii_lowercase();
    let mut labels = ["xcvr", "transceiver", "dom"].into_iter();
    let is_for = after(&description, "for").any(|rest| rest.starts_with(char::is_whitespace));
    is_for
        || labels.any(|label| {
            let rest = description.strip_prefix(label);
            rest.is_some_and(|rest| !rest.starts_with(is_in_word))
        })
}

/// What a sensor of an optic measures. Whether light is sent or received is in its words alone.
fn kind_of(sensor_type: i64, words: &str) -> Option<&'static str> {
    match sensor_type {
        CELSIUS => return Some(TEMPERATURE),
        VOLTS => return Some(VOLTAGE),
        AMPERES => return Some(BIAS_CURRENT),
        _ => {}
    }
    let is_one = |start, others: [&str; 2]| {
        after(words, start).next().is_some() || others.iter().any(|other| words.contains(other))
    };
    match (
        is_one("tx", ["transmit", "output"]),
        is_one("rx", ["receive", "input"]),
    ) {
        (true, false) => Some(TX_POWER),
        (false, true) => Some(RX_POWER),
        _ => None,
    }
}

/// What the tables that do not change between polls say.
struct Tables {
    /// The type, scale and precision of the sensors.
    sensors: Rows,
    parts: Rows,
    limits: Rows,
    ports_of_parts: Rows,
}

/// The optics among a device's parts: those with sensors first, then those without diagnostics,
/// such as copper modules.
fn optics_in(table: SensorTable, tables: &Tables) -> Vec<Optic> {
    let parts = Parts::of(&tables.parts);
    let mut ports_of_parts: BTreeMap<u32, u32> = BTreeMap::new();
    for (index, row) in tables.ports_of_parts.iter() {
        let port = row
            .oid(2)
            .and_then(|oid| oid.strip_prefix("1.3.6.1.2.1.2.2.1.1."));
        if let (Some(part), Some(Ok(port))) = (index.first(), port.map(str::parse)) {
            // The first row of a part, which is 0, is for all that use the device.
            ports_of_parts.entry(*part).or_insert(port);
        }
    }

    let mut owners: Vec<(u32, &Row, Optic)> = Vec::new();
    for (index, row) in tables.sensors.iter() {
        let (Some(part), Some(measure)) = (index.first(), Measure::of(row)) else {
            continue;
        };
        let words = parts.get(*part).map(words_of).unwrap_or_default();
        let Some(kind) = kind_of(measure.sensor_type, &words) else {
            continue;
        };
        let Some((owner, owner_row, lane)) = parts.owner_of(*part) else {
            continue;
        };
        let known = owners.iter().rposition(|(known, ..)| *known == owner);
        let at = known.unwrap_or_else(|| {
            let optic = parts.optic(owner, owner_row, &ports_of_parts);
            owners.push((owner, owner_row, optic));
            owners.len() - 1
        });
        let optic = &mut owners[at].2;
        optic.sensors.push(Sensor {
            index: index.clone(),
            kind,
            lane,
            measure,
            limits: meaningful(table.limits_of(*part, measure, &tables.limits)),
        });
        optic.texts.push(words);
    }

    let mut with_sensors = std::collections::BTreeSet::new();
    let mut optics = Vec::new();
    for (index, part, optic) in owners {
        with_sensors.insert(index);
        let mut kinds = optic.sensors.iter().map(|sensor| sensor.kind);
        let measures_light = kinds.any(|kind| kind == TX_POWER || kind == RX_POWER);
        if parts.is_optic(index, part, measures_light) {
            optics.push(optic);
        }
    }
    for (index, part) in tables.parts.iter() {
        let Some(index) = index.first().filter(|index| !with_sensors.contains(*index)) else {
            continue;
        };
        let is_identified = part
            .text(SERIAL_NUMBER)
            .or_else(|| part.text(MODEL))
            .is_some();
        let is_known = is_identified && part.number(CLASS).is_some() && !is_lane(part);
        if is_known && parts.is_optic(*index, part, false) {
            optics.push(parts.optic(*index, part, &ports_of_parts));
        }
    }
    optics
}

impl OpticsReader<'_> {
    pub(super) async fn read_sensors(
        &mut self,
        table: SensorTable,
    ) -> Result<Option<Vec<SnmpTransceiverResult>>, NotRead> {
        let types = self.first_column(table.source(), table.table(), TYPE, MAX_SENSORS);
        let Some(types) = types.await? else {
            return Ok(None);
        };
        let sensors: Vec<&RowIndex> = types
            .iter()
            .filter(|(_, row)| table.is_of_optics(row.number(TYPE)))
            .map(|(index, _)| index)
            .collect();
        if sensors.is_empty() {
            return Ok(Some(Vec::new()));
        }

        // Which parts there are, with their serial numbers, says whether an optic was swapped.
        let mut parts = self
            .reads
            .columns(PARTS, &[CLASS, SERIAL_NUMBER], MAX_PARTS)
            .await?;
        let fingerprint = fingerprint_of(table.source(), |hasher| (&types, &parts).hash(hasher));
        let optics = match self.known(&SENSORS_READ, fingerprint) {
            Some(known) => known,
            None => {
                let more = [DESCRIPTION, INSIDE, NAME, REVISION, MAKER, MODEL];
                parts.join(&self.reads.columns(PARTS, &more, MAX_PARTS).await?);
                let scales = [TYPE, SCALE, PRECISION];
                let sensors = self.reads.cells(table.table(), &scales, &sensors).await?;
                let limits = match table.limits() {
                    Some((table, columns)) => {
                        let limits = self.reads.columns_if_any(table, columns, MAX_LIMITS);
                        limits.await?
                    }
                    None => Rows::default(),
                };
                let ports = self.reads.columns_if_any(PORTS_OF_PARTS, &[2], MAX_PARTS);
                let tables = Tables {
                    sensors,
                    parts,
                    limits,
                    ports_of_parts: ports.await?,
                };
                let optics = optics_in(table, &tables);
                let size = optics.iter().map(|optic| optic.sensors.len() + 1).sum();
                self.keep(&SENSORS_READ, fingerprint, optics, size)
            }
        };

        let sensors = optics.iter().flat_map(|optic| &optic.sensors);
        let sensors: Vec<&RowIndex> = sensors.map(|sensor| &sensor.index).collect();
        let values = self
            .reads
            .cells(table.table(), &[VALUE, STATUS], &sensors)
            .await?;
        let mut read: Vec<SnmpTransceiverResult> = optics
            .iter()
            .filter_map(|optic| optic.read(&values, &self.ports))
            .collect();
        for optic in &mut read {
            optic.source = table.source().to_string();
        }
        Ok(Some(read))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::snmp::switch_tests::SWITCHES;
    use serde_json::json;

    #[test]
    fn what_a_device_calls_its_parts_is_read_as_nodes_probe_reads_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let recorded: Value = serde_json::from_str(SWITCHES)?;
        let words = &recorded["_words"];
        let mut ports = Vec::new();
        for port in words["ports"].as_array().into_iter().flatten() {
            let mut read = parse_if_mib_interfaces(&[SnmpVarbind {
                oid: format!("1.3.6.1.2.1.2.2.1.8.{}", port[0]),
                value: SnmpValue::Integer(1),
            }]);
            for read in &mut read {
                let name = |at: usize| port[1][at].as_str().map(str::to_string);
                read.name = name(0).unwrap_or_default();
                read.description = name(1);
                read.alias = name(2);
            }
            ports.append(&mut read);
        }
        let ports = PortNames::of(&ports);
        let mut texts = 0;
        for text in words["texts"].as_array().into_iter().flatten() {
            let (text, said) = (text[0].as_str().ok_or("a text")?, &text[1]);
            texts += 1;
            assert_eq!(json!(ports.named_in(text)), said["port"], "{text:?}");
            assert_eq!(json!(names_an_optic(text)), said["isOptic"], "{text:?}");
            assert_eq!(json!(is_label(text)), said["isLabel"], "{text:?}");
            let words = text.to_ascii_lowercase();
            assert_eq!(json!(lane_in(&words)), said["lane"], "{text:?}");
            assert_eq!(json!(kind_of(WATTS, &words)), said["light"], "{text:?}");
        }
        assert!(texts > 100);
        Ok(())
    }
}
