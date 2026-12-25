//! The optics of Brocade's SAN switches. Fabric OS writes their readings as text, "NA" where
//! there is nothing to read, and says no limits.

use super::units::*;
use super::*;
use crate::monitors::snmp::fibre_channel::{
    interfaces_of_ports, of_main_unit, BROCADES_PORTS, MAX_PORTS, SPECIFIER,
};

pub(super) const SOURCE: &str = "FA-EXT-MIB";

/// `swSfpStatTable`.
const READINGS: &str = "1.3.6.1.4.1.1588.2.1.1.1.28.1";

/// `connUnitPortTable`, which says who made an optic.
const IDENTITIES: &str = "1.3.6.1.3.94.1.10";
const TRANSMITTER: u32 = 8;
const MODULE: u32 = 9;
const SERIAL_NUMBER: u32 = 12;
const REVISION: u32 = 13;
const VENDOR: u32 = 14;

const NO_MODULE: i64 = 8;
const MODULES: [(i64, &str); 6] = [
    (3, "GBIC"),
    (4, "Embedded"),
    (5, "GLM"),
    (6, "GBIC"),
    (7, "GBIC"),
    (9, "SFP"),
];
const TRANSMITTERS: [(i64, &str); 6] = [
    (4, "short wave laser"),
    (5, "long wave laser"),
    (6, "copper"),
    (8, "long wave laser"),
    (9, "short wave laser"),
    (10, "long wave LED"),
];

fn optic(interface: u32, readings: &Row, identity: &Row) -> Option<SnmpTransceiverResult> {
    if identity.number(MODULE) == Some(NO_MODULE) {
        return None;
    }
    let module = identity.word(MODULE, &MODULES);
    let transmitter = identity.word(TRANSMITTER, &TRANSMITTERS);
    let form: Vec<&str> = [module, transmitter].into_iter().flatten().collect();
    let mut optic = SnmpTransceiverResult {
        interface_index: interface,
        vendor: identity.text(VENDOR),
        serial_number: identity.text(SERIAL_NUMBER),
        revision: identity.text(REVISION),
        transceiver_type: (!form.is_empty()).then(|| form.join(", ")),
        source: SOURCE.to_string(),
        ..SnmpTransceiverResult::default()
    };
    for (kind, column) in [
        (TEMPERATURE, 1),
        (VOLTAGE, 2),
        (BIAS_CURRENT, 3),
        (RX_POWER, 4),
        (TX_POWER, 5),
    ] {
        let text = readings.text(column).unwrap_or_default();
        // "-inf" is a number too: the logarithm of no light at all.
        let Some(value) = text
            .parse::<f64>()
            .ok()
            .filter(|value| *value < f64::INFINITY)
        else {
            continue;
        };
        let value = match kind {
            RX_POWER | TX_POWER => dbm(value),
            _ if value.is_infinite() => continue,
            VOLTAGE => round_to(value / 1000.0, 3),
            _ => value,
        };
        add_reading(&mut optic, kind, value, None);
    }
    let is_there =
        !optic.measurements.is_empty() || optic.vendor.is_some() || optic.serial_number.is_some();
    is_there.then_some(optic)
}

impl OpticsReader<'_> {
    pub(super) async fn read_brocades_table(
        &mut self,
    ) -> Result<Option<Vec<SnmpTransceiverResult>>, NotRead> {
        let first = self.first_column(SOURCE, READINGS, 1, MAX_PORTS);
        let Some(mut readings) = first.await? else {
            return Ok(None);
        };
        if readings.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let others = self.reads.columns(READINGS, &[2, 3, 4, 5], MAX_PORTS);
        readings.join(&others.await?);
        let serial_numbers = self
            .reads
            .columns_if_any(IDENTITIES, &[SERIAL_NUMBER], MAX_PORTS);
        let mut identities = serial_numbers.await?;

        let fingerprint = fingerprint_of(SOURCE, |hasher| {
            identities.hash(hasher);
            readings.iter().for_each(|(index, _)| index.hash(hasher));
        });
        let known = match self.known(&TABLES_READ, fingerprint) {
            Some(known) => known,
            None => {
                let once = [TRANSMITTER, MODULE, REVISION, VENDOR];
                let mut read = self
                    .reads
                    .columns_if_any(IDENTITIES, &once, MAX_PORTS)
                    .await?;
                let specifiers = self
                    .reads
                    .columns_if_any(BROCADES_PORTS, &[SPECIFIER], MAX_PORTS);
                read.join(&specifiers.await?);
                let size = read.size();
                self.keep(&TABLES_READ, fingerprint, read, size)
            }
        };
        identities.join(&known);

        let readings = of_main_unit(&readings);
        let identities = of_main_unit(&identities);
        let mut ports: BTreeMap<u32, Option<String>> =
            readings.keys().map(|port| (*port, None)).collect();
        for (index, row) in known.iter() {
            // The rows of the ports alone, which no unit has.
            if let [port] = index[..] {
                ports.insert(port, row.text(SPECIFIER));
            }
        }
        let interfaces = interfaces_of_ports(&ports, self.interfaces);
        let unknown = Row::default();
        let optics = readings.iter().filter_map(|(port, readings)| {
            let identity = identities.get(port).copied().unwrap_or(&unknown);
            optic(*interfaces.get(port)?, readings, identity)
        });
        Ok(Some(optics.collect()))
    }
}
