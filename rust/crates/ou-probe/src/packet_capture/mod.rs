//! Packet captures started from the dashboard, as Node's probe ran them
//! (`packages/Probe/Jobs/PacketCapture` and `packages/Probe/Utils/PacketCapture`).
//!
//! - [`settings`]: whether whoever runs the probe turned captures on, and its lower maximums
//!   (`PROBE_PACKET_CAPTURE_*`);
//! - [`job`]: the schedule - what the probe can capture on, the captures it is handed, Stop, and
//!   the upload of each file or the reason it failed;
//! - [`runner`]: one capture, with tcpdump writing to the probe's memory;
//! - [`pcap`], [`filter`] and [`limits`]: the parts of Node's `Common` types the probe uses.
//!
//! The conversation with OneUptime, over the probe-ingest routes:
//!
//! ```text
//! POST /probe/packet-capture/capability       { packetCaptureCapability }
//! POST /probe/packet-capture/list             { limit, runningPacketCaptureIds }
//!                                             -> { packetCaptures, stopPacketCaptureIds }
//! POST /probe/packet-capture/response/ingest  { packetCaptureId, status, endReason?,
//!                                               statusMessage?, pcapBase64? }
//! ```

pub mod filter;
pub mod job;
mod js;
pub mod limits;
pub mod pcap;
pub mod runner;
pub mod settings;

#[cfg(test)]
mod tests;

pub use job::{PacketCaptures, PACKET_CAPTURE_PROBE_CONCURRENCY, UPLOAD_TIMEOUT};
pub use settings::{
    describe_packet_capture_settings, read_packet_capture_settings, PacketCaptureSettings,
};
