//! The Common Event Format reader (`Utils/Syslog/CefParser.ts`) lives in `ou-network-events`,
//! which the syslog normalizer of the probe and of ingest share; the security parsers read it
//! from there.

pub use ou_network_events::syslog::cef::*;
