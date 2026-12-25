//! The optics (SFP, SFP+, QSFP) in a device's ports: who made them, what they measure, and
//! their limits.
//!
//! Each maker has a table of its own for them, and the standard one is a table of sensors. A
//! device is asked for its maker's first and has its optics read from the one that it has. Only
//! the readings change between polls, so a later poll reads them alone, until an optic is
//! swapped or an hour has passed, in which somebody may have changed a limit.

mod brocade;
mod port_tables;
mod sensors;
mod units;

use super::port_names::PortNames;
use super::table_rows::{NotRead, Row, RowIndex, Rows, TableReads};
use super::*;
use crate::monitors::revocation::cache::ExpiringCache;
use port_tables::PortTable;
use sensors::{Optic, SensorTable};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

/// How long the optics of one poll may take.
const BUDGET: Duration = Duration::from_secs(20);

/// How long what does not change between polls is kept.
const KEPT_FOR: Duration = Duration::from_secs(60 * 60);
const MAX_KEPT_DEVICES: usize = 2000;
/// The most cells, or sensors, that are kept of all devices.
const MAX_KEPT_CELLS: usize = 1_000_000;

/// What was read of devices while their optics were the same, by a fingerprint of these.
type Kept<T> = LazyLock<Mutex<ExpiringCache<(u64, Arc<T>)>>>;

static TABLES_READ: Kept<Rows> =
    LazyLock::new(|| Mutex::new(ExpiringCache::new(MAX_KEPT_DEVICES, MAX_KEPT_CELLS)));
static SENSORS_READ: Kept<Vec<Optic>> =
    LazyLock::new(|| Mutex::new(ExpiringCache::new(MAX_KEPT_DEVICES, MAX_KEPT_CELLS)));
/// Where optics of devices were found last.
static SOURCES: LazyLock<Mutex<ExpiringCache<&'static str>>> =
    LazyLock::new(|| Mutex::new(ExpiringCache::new(MAX_KEPT_DEVICES, MAX_KEPT_DEVICES)));

#[derive(Clone, Copy)]
enum Source {
    Sensors(SensorTable),
    Ports(&'static PortTable),
    Brocade,
}

/// Where a device of this kind has its optics, in the order in which it is asked.
fn sources_of(sys_object_id: Option<&str>) -> Vec<Source> {
    let standard = Source::Sensors(SensorTable::Standard);
    let object = sys_object_id.unwrap_or_default();
    let enterprise = object.strip_prefix("1.3.6.1.4.1.").unwrap_or_default();
    let enterprise = enterprise.split('.').next().unwrap_or_default();
    match enterprise {
        "9" => vec![Source::Sensors(SensorTable::Cisco), standard],
        "11" => vec![Source::Ports(&port_tables::ARUBA_OS_SWITCH), standard],
        "1588" => vec![Source::Brocade, standard],
        "2076" => vec![Source::Ports(&port_tables::CAMBIUM), standard],
        "2636" => vec![Source::Ports(&port_tables::JUNIPER), standard],
        "14988" => vec![Source::Ports(&port_tables::MIKROTIK)],
        "17713" if oid_is_under(object, "1.3.6.1.4.1.17713.24") => {
            vec![Source::Ports(&port_tables::CAMBIUM), standard]
        }
        "25506" => vec![Source::Ports(&port_tables::COMWARE), standard],
        "30065" => vec![Source::Sensors(SensorTable::Arista)],
        _ => vec![standard],
    }
}

/// The optics of a device, and the name of the table they were read from. Without a name the
/// device has no such table, and nothing is known of its optics.
type Optics = (Vec<SnmpTransceiverResult>, Option<String>);

struct OpticsReader<'a> {
    reads: TableReads<'a>,
    ports: PortNames,
    interfaces: &'a [SnmpInterface],
    /// Whose optics these are. Nothing is kept of a device without a name.
    device: Option<&'a str>,
    now: Instant,
}

/// Reads the optics in these ports of a device. An answer that is lost makes the whole read
/// fail: an optic that was not read must not pass for one that was pulled.
pub(super) async fn read_optics(
    session: &mut SnmpSession,
    config: &SnmpPollConfig,
    sys_object_id: Option<&str>,
    interfaces: &[SnmpInterface],
    now: Instant,
) -> Result<Optics, NotRead> {
    let mut reader = OpticsReader {
        reads: TableReads::new(session, config, BUDGET),
        ports: PortNames::of(interfaces),
        interfaces,
        device: config.inventory_cache_key.as_deref(),
        now,
    };
    for source in sources_of(sys_object_id) {
        let (name, optics) = match source {
            Source::Sensors(table) => (table.source(), reader.read_sensors(table).await?),
            Source::Ports(table) => (table.source, reader.read_port_table(table).await?),
            Source::Brocade => (brocade::SOURCE, reader.read_brocades_table().await?),
        };
        let Some(mut optics) = optics else {
            continue;
        };
        optics.sort_by_key(|optic| optic.interface_index);
        // One optic to a port: the first that was found for it.
        optics.dedup_by_key(|optic| optic.interface_index);
        if let Some(device) = reader.device.filter(|_| !optics.is_empty()) {
            let until = now + KEPT_FOR;
            SOURCES.lock().set(device, name, 1, until, now);
        }
        return Ok((optics, Some(name.to_string())));
    }
    Ok((Vec::new(), None))
}

impl OpticsReader<'_> {
    /// The column that says whether a device has a table. A table without rows is answered in
    /// the same way as one that is not there: it is empty when optics of the device were found
    /// in it within the last hour, and they have been pulled.
    async fn first_column(
        &mut self,
        source: &'static str,
        table: &str,
        column: u32,
        max_rows: usize,
    ) -> Result<Option<Rows>, NotRead> {
        let rows = match self.reads.columns(table, &[column], max_rows).await {
            Err(NotRead::Refused(_)) => return Ok(None),
            read => read?,
        };
        let had_optics = || {
            let source_then = SOURCES.lock().get(self.device?, self.now);
            source_then.filter(|then| *then == source)
        };
        Ok((!rows.is_empty() || had_optics().is_some()).then_some(rows))
    }

    /// What was read of the device when it had the same optics, unless that is an hour ago.
    fn known<T>(&self, kept: &Kept<T>, fingerprint: u64) -> Option<Arc<T>> {
        let known = kept.lock().get(self.device?, self.now);
        known
            .filter(|(of, _)| *of == fingerprint)
            .map(|(_, known)| known)
    }

    fn keep<T>(&self, kept: &Kept<T>, fingerprint: u64, read: T, size: usize) -> Arc<T> {
        let read = Arc::new(read);
        if let Some(device) = self.device {
            let entry = (fingerprint, Arc::clone(&read));
            let until = self.now + KEPT_FOR;
            kept.lock().set(device, entry, size, until, self.now);
        }
        read
    }
}

/// What changes with the optics of a device, as a number.
fn fingerprint_of(source: &str, optics: impl FnOnce(&mut DefaultHasher)) -> u64 {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    optics(&mut hasher);
    hasher.finish()
}
