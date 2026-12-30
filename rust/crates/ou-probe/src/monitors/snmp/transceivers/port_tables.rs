//! The makers' own tables of optics, with a row for each port that holds one.

use super::units::*;
use super::*;

/// Juniper's readings of each lane of an optic that has several.
const JUNIPERS_LANES: &str = "1.3.6.1.4.1.2636.3.60.1.2.1";
const JUNIPERS_NUMBER_OF_LANES: u32 = 30;

const MAX_PORT_ROWS: usize = 1024;
const MAX_LANE_ROWS: usize = 4096;

/// One reading of an optic.
struct Reading {
    kind: &'static str,
    column: u32,
    unit: Unit,
    /// Where its limits begin: high alarm, low alarm, high warning and low warning, one after
    /// the other. Of several such sets the first that says something counts.
    limits: &'static [(u32, Unit)],
}

const fn reading(
    kind: &'static str,
    column: u32,
    unit: Unit,
    limits: &'static [(u32, Unit)],
) -> Reading {
    Reading {
        kind,
        column,
        unit,
        limits,
    }
}

/// A table with a row for each port.
pub(super) struct PortTable {
    pub(super) source: &'static str,
    table: &'static str,
    /// The column that says whether the device has the table.
    first: u32,
    /// Read at every poll too.
    each_poll: &'static [u32],
    /// Read when an optic is new, as its limits are.
    once: &'static [u32],
    vendor: Option<u32>,
    part_number: Option<u32>,
    serial_number: Option<u32>,
    revision: Option<u32>,
    form: Option<u32>,
    readings: [Reading; 5],
    /// Adds what only this maker has. False for a cage without an optic.
    complete: fn(&Row, &mut SnmpTransceiverResult) -> bool,
}

pub(super) static JUNIPER: PortTable = PortTable {
    source: "JUNIPER-DOM-MIB",
    table: "1.3.6.1.4.1.2636.3.60.1.1.1",
    first: 5,
    each_poll: &[6, 7, 8, 25, JUNIPERS_NUMBER_OF_LANES],
    once: &[],
    vendor: None,
    part_number: None,
    serial_number: None,
    revision: None,
    form: None,
    readings: [
        reading(RX_POWER, 5, Unit::DbmSteps(2), &[(9, Unit::DbmSteps(2))]),
        reading(BIAS_CURRENT, 6, Unit::Steps(3), &[(13, Unit::Steps(3))]),
        reading(TX_POWER, 7, Unit::DbmSteps(2), &[(17, Unit::DbmSteps(2))]),
        reading(TEMPERATURE, 8, Unit::Steps(0), &[(21, Unit::Steps(0))]),
        reading(VOLTAGE, 25, Unit::Steps(3), &[(26, Unit::Steps(3))]),
    ],
    complete: |_, _| true,
};

pub(super) static MIKROTIK: PortTable = PortTable {
    source: "MIKROTIK-MIB",
    table: "1.3.6.1.4.1.14988.1.1.19.1",
    first: 2,
    each_poll: &[3, 4, 6, 7, 8, 9, 10, 11, 12],
    once: &[5],
    vendor: Some(11),
    part_number: None,
    serial_number: Some(12),
    revision: None,
    form: None,
    readings: [
        reading(TEMPERATURE, 6, Unit::Steps(0), &[]),
        reading(VOLTAGE, 7, Unit::Steps(3), &[]),
        reading(BIAS_CURRENT, 8, Unit::Steps(0), &[]),
        reading(TX_POWER, 9, Unit::DbmSteps(3), &[]),
        reading(RX_POWER, 10, Unit::DbmSteps(3), &[]),
    ],
    complete: |row, optic| {
        optic.wavelength_nm = wavelength(Unit::Steps(2).read(row, 5));
        optic.faults = faults(row.number(3) == Some(1), row.number(4) == Some(1));
        // An empty cage has a row of zeros.
        reports_voltage(optic) || optic.vendor.is_some() || optic.serial_number.is_some()
    },
};

pub(super) static COMWARE: PortTable = PortTable {
    source: "HH3C-TRANSCEIVER-INFO-MIB",
    table: "1.3.6.1.4.1.25506.2.70.1.1",
    first: 5,
    each_poll: &[4, 9, 12, 15, 16, 17, 38],
    once: &[2, 3, 40, 49],
    vendor: Some(4),
    part_number: Some(49),
    serial_number: Some(5),
    revision: Some(40),
    form: Some(2),
    readings: [
        // Newer switches have the limits of the power in dBm as well.
        reading(
            TX_POWER,
            9,
            Unit::DbmSteps(2),
            &[(52, Unit::DbmSteps(2)), (30, Unit::TenthsOfMicrowatts)],
        ),
        reading(
            RX_POWER,
            12,
            Unit::DbmSteps(2),
            &[(56, Unit::DbmSteps(2)), (34, Unit::TenthsOfMicrowatts)],
        ),
        reading(TEMPERATURE, 15, Unit::Steps(0), &[(18, Unit::Steps(3))]),
        reading(VOLTAGE, 16, Unit::Steps(2), &[(22, Unit::Steps(4))]),
        reading(BIAS_CURRENT, 17, Unit::Steps(2), &[(26, Unit::Steps(3))]),
    ],
    complete: |row, optic| {
        optic.wavelength_nm = wavelength(Unit::Steps(0).read(row, 3));
        // The bits of an octet are counted from its highest one.
        let has_error = |bit: usize| {
            let octet = row.octets(38).and_then(|octets| octets.get(bit / 8));
            octet.is_some_and(|octet| octet >> (7 - bit % 8) & 1 == 1)
        };
        optic.faults = faults(has_error(16), has_error(12));
        optic.vendor.is_some() || optic.serial_number.is_some() || !optic.measurements.is_empty()
    },
};

pub(super) static ARUBA_OS_SWITCH: PortTable = PortTable {
    source: "HP-ICF-TRANSCEIVER-MIB",
    table: "1.3.6.1.4.1.11.2.14.11.5.1.82.1.1.1",
    first: 4,
    each_poll: &[3, 9, 11, 12, 13, 14, 15],
    once: &[5, 7],
    vendor: None,
    part_number: Some(3),
    serial_number: Some(4),
    revision: None,
    form: Some(5),
    readings: [
        reading(TEMPERATURE, 11, Unit::Steps(3), &[(18, Unit::Steps(3))]),
        reading(VOLTAGE, 12, Unit::Steps(4), &[(22, Unit::Steps(4))]),
        reading(BIAS_CURRENT, 13, Unit::Steps(3), &[(26, Unit::Steps(3))]),
        reading(
            TX_POWER,
            14,
            Unit::DbmSteps(3),
            &[(30, Unit::TenthsOfMicrowatts)],
        ),
        reading(
            RX_POWER,
            15,
            Unit::DbmSteps(3),
            &[(34, Unit::TenthsOfMicrowatts)],
        ),
    ],
    complete: |row, optic| {
        reports_voltage(optic);
        let has_diagnostics = row.number(9) == Some(1);
        if !has_diagnostics {
            optic.measurements.clear();
        }
        // "850nm", "1310.5 nm".
        optic.wavelength_nm = wavelength(row.text(7).and_then(|text| {
            let text = text.trim_start_matches(|c: char| !c.is_ascii_digit());
            let end = text.find(|c: char| !c.is_ascii_digit() && c != '.');
            text[..end.unwrap_or(text.len())].parse().ok()
        }));
        optic.part_number.is_some() || optic.serial_number.is_some()
    },
};

const CAMBIUMS_FORMS: [(i64, &str); 11] = [
    (1, "1000BASE-T"),
    (2, "1000BASE-CX"),
    (3, "1000BASE-LX"),
    (4, "1000BASE-SX"),
    (5, "10GBASE-SR"),
    (6, "10GBASE-LR"),
    (7, "10GBASE-ER"),
    (8, "10GBASE-LRM"),
    (9, "10GBASE-SW"),
    (10, "10GBASE-LW"),
    (11, "10GBASE-EW"),
];

pub(super) static CAMBIUM: PortTable = PortTable {
    source: "CAMBIUM-NETWORKS-TRANSCEIVER-MIB",
    table: "1.3.6.1.4.1.2076.81.18.1.1.11",
    first: 9,
    each_poll: &[5, 11, 12, 13, 14, 15],
    once: &[3, 4, 7, 8],
    vendor: Some(5),
    part_number: Some(7),
    serial_number: Some(9),
    revision: Some(8),
    form: None,
    readings: [
        reading(TEMPERATURE, 11, Unit::Steps(0), &[]),
        reading(VOLTAGE, 12, Unit::Steps(3), &[]),
        reading(BIAS_CURRENT, 13, Unit::Steps(3), &[]),
        reading(TX_POWER, 14, Unit::Microwatts, &[]),
        reading(RX_POWER, 15, Unit::Microwatts, &[]),
    ],
    complete: |row, optic| {
        let has_temperature = optic.measurements.contains_key(TEMPERATURE);
        // A copper module answers zero microwatts, which is not a dark fibre.
        let has_diagnostics = reports_voltage(optic) || has_temperature;
        if !has_diagnostics {
            optic.measurements.clear();
        }
        optic.wavelength_nm = wavelength(Unit::Steps(0).read(row, 4));
        optic.transceiver_type = row.word(3, &CAMBIUMS_FORMS).map(str::to_string);
        optic.vendor.is_some() || optic.serial_number.is_some() || has_temperature
    },
};

/// Whether an optic reports its supply voltage. One of zero is no report, and is taken out.
fn reports_voltage(optic: &mut SnmpTransceiverResult) -> bool {
    let voltage = optic.measurements.get(VOLTAGE);
    let mut readings = voltage.iter().flat_map(|voltage| &voltage.readings);
    let is_reported = readings.any(|reading| reading.value > 0.0);
    if !is_reported {
        optic.measurements.remove(VOLTAGE);
    }
    is_reported
}

fn wavelength(nanometers: Option<f64>) -> Option<f64> {
    nanometers.filter(|nanometers| *nanometers > 0.0)
}

fn faults(has_no_signal: bool, has_transmitter_fault: bool) -> Option<Vec<String>> {
    let faults: Vec<String> = [
        (has_no_signal, "rxLossOfSignal"),
        (has_transmitter_fault, "txFault"),
    ]
    .into_iter()
    .filter(|(is_so, _)| *is_so)
    .map(|(_, fault)| fault.to_string())
    .collect();
    (!faults.is_empty()).then_some(faults)
}

impl PortTable {
    /// The columns of the first reads of an optic that its later ones leave out.
    fn once(&self) -> Vec<u32> {
        let limits = self.readings.iter().flat_map(|reading| reading.limits);
        let limits = limits.flat_map(|(first, _)| *first..first + 4);
        self.once.iter().copied().chain(limits).collect()
    }

    fn optic(&self, port: u32, row: &Row) -> Option<SnmpTransceiverResult> {
        let text = |column: Option<u32>| row.text(column?);
        let mut optic = SnmpTransceiverResult {
            interface_index: port,
            vendor: text(self.vendor),
            part_number: text(self.part_number),
            serial_number: text(self.serial_number),
            revision: text(self.revision),
            transceiver_type: text(self.form),
            source: self.source.to_string(),
            ..SnmpTransceiverResult::default()
        };
        for reading in &self.readings {
            let Some(value) = reading.unit.read(row, reading.column) else {
                continue;
            };
            let thresholds = reading.limits.iter().find_map(|(first, unit)| {
                meaningful(SnmpTransceiverThresholds {
                    high_alarm: unit.read(row, *first),
                    low_alarm: unit.read(row, first + 1),
                    high_warning: unit.read(row, first + 2),
                    low_warning: unit.read(row, first + 3),
                })
            });
            add_reading(&mut optic, reading.kind, value, thresholds);
        }
        (self.complete)(row, &mut optic).then_some(optic)
    }
}

/// Puts the readings of each lane in the place of those of the whole module.
fn read_lanes(optic: &mut SnmpTransceiverResult, lanes: &Rows) {
    for (kind, column, unit) in [
        (RX_POWER, 6, Unit::DbmSteps(2)),
        (BIAS_CURRENT, 7, Unit::Steps(3)),
        (TX_POWER, 8, Unit::DbmSteps(2)),
    ] {
        let lanes = lanes.under(optic.interface_index);
        let readings: Vec<SnmpTransceiverReading> = lanes
            .filter_map(|(index, row)| {
                let lane = Some(*index.get(1)?);
                let value = unit.read(row, column)?;
                Some(SnmpTransceiverReading { value, lane })
            })
            .collect();
        if !readings.is_empty() {
            let measurement = optic.measurements.entry(kind.to_string());
            measurement.or_default().readings = readings;
        }
    }
}

impl OpticsReader<'_> {
    pub(super) async fn read_port_table(
        &mut self,
        table: &'static PortTable,
    ) -> Result<Option<Vec<SnmpTransceiverResult>>, NotRead> {
        let first = self.first_column(table.source, table.table, table.first, MAX_PORT_ROWS);
        let Some(mut rows) = first.await? else {
            return Ok(None);
        };
        if rows.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let others = self
            .reads
            .columns(table.table, table.each_poll, MAX_PORT_ROWS);
        rows.join(&others.await?);

        let fingerprint = fingerprint_of(table.source, |hasher| {
            for (index, row) in rows.iter() {
                let serial_number = table.serial_number.and_then(|column| row.text(column));
                (index, serial_number).hash(hasher);
            }
        });
        let known = match self.known(&TABLES_READ, fingerprint) {
            Some(known) => known,
            None => {
                let once = table.once();
                let read = self.reads.columns_if_any(table.table, &once, MAX_PORT_ROWS);
                let read = read.await?;
                let size = read.size();
                self.keep(&TABLES_READ, fingerprint, read, size)
            }
        };
        rows.join(&known);

        let has_lanes = |row: &Row| {
            table.source == JUNIPER.source && row.number(JUNIPERS_NUMBER_OF_LANES) > Some(1)
        };
        let lanes = if rows.iter().any(|(_, row)| has_lanes(row)) {
            let columns = [6, 7, 8];
            let lanes = self
                .reads
                .columns_if_any(JUNIPERS_LANES, &columns, MAX_LANE_ROWS);
            lanes.await?
        } else {
            Rows::default()
        };

        let mut optics = Vec::new();
        for (index, row) in rows.iter() {
            let by_number = index.first().filter(|port| self.ports.has(**port));
            let port = by_number.copied().or_else(|| {
                // RouterOS says the name of the port as well.
                let name = (table.source == MIKROTIK.source).then(|| row.text(2))??;
                self.ports.named_in(&name)
            });
            let Some(mut optic) = port.and_then(|port| table.optic(port, row)) else {
                continue;
            };
            if has_lanes(row) {
                read_lanes(&mut optic, &lanes);
            }
            optics.push(optic);
        }
        Ok(Some(optics))
    }
}
