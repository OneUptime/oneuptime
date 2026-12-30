//! What the readings of a connection to a device manager are called: `ou-domain-core` writes them
//! at each read of the connection, and `ou-monitor` judges its devices' monitors by them.

/// The attribute that names the connection a reading is of.
pub const CONNECTION_ID: &str = "oneuptime.managed_device.connection.id";

/// The attribute that names its service.
pub const PROVIDER: &str = "oneuptime.managed_device.provider";

/// The metric of the connection's own readings: the minutes since a read of it last worked.
pub const CONNECTION_READ_AGE: &str = "oneuptime.managed_device.connection.read.age";

/// The attribute of the reading of a read that worked: whether it recorded every device in service.
/// A device without a reading of its own has then left, or is a host that telemetry reports.
pub const READ_EVERY_DEVICE: &str = "oneuptime.managed_device.connection.read.every_device";
