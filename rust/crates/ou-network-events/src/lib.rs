//! What happened on the network, in one vocabulary (`packages/Common/Types/NetworkEvent` and
//! `packages/Common/Utils/NetworkEvent` of the Node server).
//!
//! Every vendor words the same thing its own way: a Cisco switch logs
//! `%LINK-3-UPDOWN: Interface Gi0/1, changed state to down`, an Extreme one
//! `Port 1:12 link down`, and a standard SNMP trap says linkDown. All are the same event, and a
//! person who wants to be told when an interface goes down should not have to know any of
//! them. So each recognised message is stored as a log with the name of what happened
//! (`event.name` = `interface.down`), `event.domain` = `network`, and what it happened to in
//! the attribute the event names as its subject. Network Events, searches, Logs monitors and
//! dashboards then work on the event, whoever made the device.
//!
//! - [`address_range`]: shared IPv4 scan-target and IPv4/IPv6 CIDR parsers and matchers.
//! - [`event_type`]: the built-in events, their kinds and categories.
//! - [`attribute`]: the attributes an event is stored with.
//! - [`device_text`]: the texts a network device keeps, and how probes write them.
//! - [`device_vendor`]: who made a network device, as the syslog parsers read it.
//! - [`log`]: a log completed as a network event (`markNetworkEvent`).
//! - [`own_mac`]: which of its interfaces' MAC addresses a device is known by.
//! - [`snmp_trap`]: the standard SNMP traps (linkDown, linkUp, coldStart, warmStart) as events.
//! - [`rmon_alarm`]: the traps of a switch's own thresholds, and the counters they are about.
//! - [`system_name`]: which SNMP system names name a device.
//! - [`syslog`]: a syslog message's own format read, and the event it is named.
//! - [`vendor_health_template`]: which OIDs and tables tell of the health of a maker's device.

pub mod address_range;
pub mod attribute;
pub mod device_text;
pub mod device_vendor;
pub mod event_type;
pub mod log;
pub mod own_mac;
pub mod rmon_alarm;
pub mod snmp_trap;
pub mod syslog;
pub mod system_name;
pub mod text;
pub mod vendor_health_template;

pub use attribute::{
    NetworkEventAttribute, MAX_NETWORK_EVENT_MESSAGE_LENGTH, MAX_NETWORK_EVENT_SUBJECT_LENGTH,
    NETWORK_EVENT_DOMAIN,
};
pub use event_type::{
    NetworkEventCategory, NetworkEventDefinition, NetworkEventKind, NetworkEventType,
    MAX_NETWORK_EVENT_NAME_LENGTH, NETWORK_EVENT_DEFINITIONS,
};
pub use log::{mark_network_event, network_event_class_attributes, network_event_name};
