//! What a device says of its hardware where its table of parts (ENTITY-MIB) does not: in objects
//! of its maker (`SnmpVendorIdentity` of the Node probe). And what a discovery scan reads of the
//! hardware of a host it found (`probeHardwareIdentity`).

use super::*;
use ou_network_events::own_mac::{own_mac, Port};

/// One thing that a maker's devices say of themselves in an object of their own.
struct OwnObject {
    /// What it is called in a report.
    field: &'static str,
    /// The object.
    oid: &'static str,
    /// What its text says of the field.
    read: fn(&str) -> Option<&str>,
}

/// The arc under which a maker's devices give their `sysObjectID`, and their own objects.
type Maker = (&'static str, &'static [OwnObject]);

const fn whole(field: &'static str, oid: &'static str) -> OwnObject {
    OwnObject {
        field,
        oid,
        read: whole_text,
    }
}

/// The makers whose devices say these things in objects of their own. No other device is asked: one
/// that is asked for an object it does not have may not answer at all.
const MAKERS: [Maker; 4] = [
    // FortiGate: fnSysSerial and fgSysVersion.
    (
        "1.3.6.1.4.1.12356.101",
        &[
            whole("serialNumber", "1.3.6.1.4.1.12356.100.1.1.1.0"),
            whole("firmwareVersion", "1.3.6.1.4.1.12356.101.4.1.1.0"),
            OwnObject {
                field: "softwareVersion",
                oid: "1.3.6.1.4.1.12356.101.4.1.1.0",
                read: fortios_release,
            },
        ],
    ),
    // Juniper: jnxBoxSerialNo. Its sysDescr names the model and the release.
    (
        "1.3.6.1.4.1.2636",
        &[whole("serialNumber", "1.3.6.1.4.1.2636.3.1.3.0")],
    ),
    // MikroTik: mtxrSerialNumber, mtxrFirmwareVersion (of the board), mtxrLicVersion (of
    // RouterOS) and mtxrBoardName.
    (
        "1.3.6.1.4.1.14988",
        &[
            whole("serialNumber", "1.3.6.1.4.1.14988.1.1.7.3.0"),
            whole("firmwareVersion", "1.3.6.1.4.1.14988.1.1.7.4.0"),
            whole("softwareVersion", "1.3.6.1.4.1.14988.1.1.4.4.0"),
            whole("model", "1.3.6.1.4.1.14988.1.1.7.9.0"),
        ],
    ),
    // Sophos firewall: sfosDeviceAppKey, sfosDeviceType and sfosDeviceFWVersion. The firmware is
    // its operating system.
    (
        "1.3.6.1.4.1.2604.5",
        &[
            whole("serialNumber", "1.3.6.1.4.1.2604.5.1.1.4.0"),
            whole("model", "1.3.6.1.4.1.2604.5.1.1.2.0"),
            whole("firmwareVersion", "1.3.6.1.4.1.2604.5.1.1.3.0"),
            whole("softwareVersion", "1.3.6.1.4.1.2604.5.1.1.3.0"),
        ],
    ),
];

fn whole_text(text: &str) -> Option<&str> {
    (!text.is_empty()).then_some(text)
}

/// `7.2.6` of `v7.2.6,build1575,230926 (GA.F)`.
fn fortios_release(text: &str) -> Option<&str> {
    let text = text.strip_prefix('v').unwrap_or(text);
    let mut end = 0;
    for part in 0..3 {
        if part > 0 {
            text[end..].strip_prefix('.')?;
            end += 1;
        }
        let digits = text[end..].bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=4).contains(&digits) {
            return None;
        }
        end += digits;
    }
    let goes_on = |next: char| next.is_ascii_alphanumeric() || next == '_';
    (!text[end..].starts_with(goes_on)).then(|| &text[..end])
}

/// The text of the object `oid`. What is not text is no serial number and no release.
fn text_of<'a>(said: &'a [SnmpVarbind], oid: &str) -> Option<&'a str> {
    match &said.iter().find(|varbind| varbind.oid == oid)?.value {
        SnmpValue::OctetString(bytes) if is_printable(bytes) => {
            std::str::from_utf8(bytes).ok().map(str::trim)
        }
        _ => None,
    }
}

/// Adds to `info` what the table of parts left out and the device's maker keeps in objects of its
/// own. What the table said is never replaced.
pub(super) async fn add_what_its_maker_keeps(
    session: &mut SnmpSession,
    sys_object_id: Option<&str>,
    info: &mut Map<String, Value>,
    timeout: Duration,
) -> Result<(), (String, bool)> {
    let sys_object_id = sys_object_id.unwrap_or_default();
    let left_out: Vec<&OwnObject> = MAKERS
        .iter()
        .filter(|(arc, _)| oid_is_under(sys_object_id, arc))
        .flat_map(|(_, objects)| *objects)
        .filter(|object| !info.contains_key(object.field))
        .collect();
    if left_out.is_empty() {
        return Ok(());
    }
    let mut oids: Vec<String> = left_out.iter().map(|object| object.oid.into()).collect();
    oids.dedup();
    let said = session.get_scalars(&oids, timeout).await?;
    for object in left_out {
        if let Some(value) = text_of(&said, object.oid).and_then(object.read) {
            info.insert(object.field.to_string(), Value::from(value));
        }
    }
    Ok(())
}

/// How long a scan reads one host's hardware.
const SCAN_BUDGET: Duration = Duration::from_secs(5);
/// How many rows of a table a scan asks for at once.
const ROWS_AT_ONCE: i64 = 20;
/// How many rows of a table a scan looks at, two requests' worth: the first ports and the chassis
/// are near the top, and all of a large router is for its polls to read.
const MAX_ROWS: usize = 39;
/// A table's columns that say what an interface is, and its MAC address.
const PORT_COLUMNS: [&str; 2] = ["1.3.6.1.2.1.2.2.1.3", "1.3.6.1.2.1.2.2.1.6"];
const PART_CLASS: &str = "1.3.6.1.2.1.47.1.1.1.1.5";
/// What a scan reads of the chassis: its model, serial number, firmware and software.
const CHASSIS_COLUMNS: [&str; 4] = [
    "1.3.6.1.2.1.47.1.1.1.1.13",
    "1.3.6.1.2.1.47.1.1.1.1.11",
    "1.3.6.1.2.1.47.1.1.1.1.9",
    "1.3.6.1.2.1.47.1.1.1.1.10",
];

/// What a scan reads of the hardware of a host it found, by the names of its report.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScannedHardware {
    /// The MAC address of one of its own ports.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scanned_mac_address: Option<String>,
    /// Its model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Its serial number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    /// The release of its firmware.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub firmware_version: Option<String>,
    /// The release of its software.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub software_version: Option<String>,
}

impl ScannedHardware {
    fn take(&mut self, info: &Map<String, Value>) {
        let text = |field| info.get(field).and_then(Value::as_str).map(str::to_string);
        self.model = text("model");
        self.serial_number = text("serialNumber");
        self.firmware_version = text("firmwareVersion");
        self.software_version = text("softwareVersion");
    }
}

/// Reads the hardware of a host that answered `config`. The host is found already, so nothing
/// here is a failure: what could not be read in time is left out.
pub(crate) async fn read_scanned_hardware(
    config: &SnmpPollConfig,
    sys_object_id: Option<&str>,
) -> ScannedHardware {
    let mut hardware = ScannedHardware::default();
    let reading = read_into(&mut hardware, config, sys_object_id);
    if tokio::time::timeout(SCAN_BUDGET, reading).await.is_err() {
        tracing::debug!(host = %config.hostname, "a scan had no time left for the rest of a host's hardware");
    }
    hardware
}

/// Each of the three parts for itself: a device that lacks one may have the others. What is read
/// is in `hardware` at once, so that running out of time loses none of it.
async fn read_into(
    hardware: &mut ScannedHardware,
    config: &SnmpPollConfig,
    sys_object_id: Option<&str>,
) {
    fn known<T>(host: &str, read: Result<T, (String, bool)>) -> Option<T> {
        read.map_err(|(cause, _)| {
            tracing::debug!(
                host,
                cause,
                "a scan could not read all of a host's hardware"
            );
        })
        .ok()
    }
    let (host, timeout) = (config.hostname.as_str(), config.timeout);
    let target = resolve_snmp_target(host, config.port, timeout).await;
    let session = target.and_then(|target| {
        SnmpSession::from_config(target, config).map_err(|cause| (cause, false))
    });
    let Some(mut session) = known(host, session) else {
        return;
    };
    let mac = read_own_mac(&mut session, timeout).await;
    hardware.scanned_mac_address = known(host, mac).flatten();
    let chassis = read_chassis(&mut session, timeout).await;
    let mut info = known(host, chassis).unwrap_or_default();
    hardware.take(&info);
    let kept = add_what_its_maker_keeps(&mut session, sys_object_id, &mut info, timeout).await;
    if known(host, kept).is_some() {
        hardware.take(&info);
    }
}

async fn read_own_mac(
    session: &mut SnmpSession,
    timeout: Duration,
) -> Result<Option<String>, (String, bool)> {
    let mut varbinds = Vec::new();
    for column in PORT_COLUMNS {
        let walk = session.walk_subtree(column, MAX_ROWS, timeout, ROWS_AT_ONCE);
        varbinds.append(&mut walk.await?);
    }
    let interfaces = parse_if_mib_interfaces(&varbinds);
    let ports: Vec<Port<'_>> = interfaces
        .iter()
        .filter_map(|interface| {
            Some(Port {
                index: interface.interface_index,
                mac: interface.mac_address.as_deref()?,
                interface_type: interface.interface_type,
            })
        })
        .collect();
    Ok(own_mac(&ports).map(str::to_string))
}

/// What the chassis says, and no other part: among the first rows of the table a part with a
/// serial number may be a module or an optic, and a wrong serial number is worse than none.
async fn read_chassis(
    session: &mut SnmpSession,
    timeout: Duration,
) -> Result<Map<String, Value>, (String, bool)> {
    let classes = session
        .walk_subtree(PART_CLASS, MAX_ROWS, timeout, ROWS_AT_ONCE)
        .await?;
    let is_chassis =
        |class: &SnmpVarbind| class.value.as_u64() == Some(u64::from(ENT_PHYSICAL_CLASS_CHASSIS));
    let Some(chassis) = classes.into_iter().find(is_chassis) else {
        return Ok(Map::new());
    };
    let row = chassis.oid.strip_prefix(PART_CLASS).unwrap_or_default();
    let cells = CHASSIS_COLUMNS.map(|column| format!("{column}{row}"));
    let mut read = session.get_scalars(&cells, timeout).await?;
    read.push(chassis);
    Ok(parse_chassis_entity_info(&read))
}
