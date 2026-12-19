//! From a vendor's syslog line to attributes anyone can search (`Utils/Syslog` of the Node
//! server): the line's header, whose format its message is, what it says, and the network
//! event it is.

pub mod catalog;
pub mod cef;
pub mod key_value;
pub mod message;
pub mod normalizer;
pub mod structured_data;
pub mod vendor;
pub mod vendors;
