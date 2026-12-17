//! From a vendor's syslog line to attributes anyone can search (`Utils/Syslog` of the Node
//! server): whose format a message is, what it says, and the network event it is.

pub mod catalog;
pub mod cef;
pub mod key_value;
pub mod normalizer;
pub mod vendor;
pub mod vendors;
